use crate::{
    edit::{Document, Source, Timeline},
    files::{self, Bundle, MOVIES},
    transcript::MAX_DURATION,
};
use anyhow::{Context, Result, bail, ensure};
use pulse_ui::egui::ColorImage;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::Duration,
};
use windows::{
    Foundation::TimeSpan,
    Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform, ColorManagementMode,
        ExifOrientationMode,
    },
    Media::{
        Editing::{MediaClip, MediaComposition, MediaTrimmingPreference, VideoFramePrecision},
        MediaProperties::{MediaEncodingProfile, VideoEncodingQuality},
        Transcoding::TranscodeFailureReason,
    },
    Storage::StorageFile,
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::HSTRING,
};
use windows_future::{AsyncOperationProgressHandler, AsyncStatus};

#[derive(Clone, Debug)]
pub struct Movie {
    pub path: PathBuf,
    pub source: Source,
    pub width: u32,
    pub height: u32,
}

#[derive(Default)]
pub struct Render {
    pub cancel: AtomicBool,
    pub percent: AtomicU32,
}

pub fn runtime<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { RoUninitialize() }
        }
    }
    // Every media worker owns a fresh MTA and releases its WinRT objects
    // before the apartment is torn down, including on early errors.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
    let _guard = Apartment;
    work()
}

pub fn ticks(ms: u64) -> TimeSpan {
    TimeSpan {
        Duration: ms as i64 * 10_000,
    }
}

fn storage(path: &Path) -> Result<StorageFile> {
    files::local(path)?;
    StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?
        .join()
        .context("Cannot open local media")
}

fn open(path: &Path) -> Result<(Movie, MediaClip)> {
    ensure!(
        MOVIES.contains(&files::extension(path).as_str()),
        "Choose a local video file"
    );
    let clip = MediaClip::CreateFromFileAsync(&storage(path)?)?.join()
        .context("Windows cannot decode this video. Try an H.264/AAC MP4 or check the installed media features")?;
    let duration = clip.OriginalDuration()?.Duration;
    ensure!(
        duration > 0 && duration <= ticks(MAX_DURATION).Duration,
        "Choose a video up to 7 days long"
    );
    let properties = clip
        .GetVideoEncodingProperties()
        .context("A video track is required")?;
    let (width, height) = (properties.Width()?, properties.Height()?);
    ensure!(width > 0 && height > 0, "No video frames found");
    let movie = Movie {
        path: path.to_path_buf(),
        source: Source {
            file_name: path
                .file_name()
                .context("Missing video name")?
                .to_string_lossy()
                .into_owned(),
            bytes: fs::metadata(path)?.len(),
            duration_ms: (duration as u64).div_ceil(10_000),
        },
        width,
        height,
    };
    Ok((movie, clip))
}

pub fn probe(path: &Path) -> Result<Movie> {
    runtime(|| Ok(open(path)?.0))
}

impl Movie {
    pub fn size(&self, edge: u32) -> (u32, u32) {
        let scale = (edge as f64 / self.width.max(self.height) as f64).min(1.);
        let even = |n| ((n as f64 * scale).round() as u32 & !1).max(2);
        (even(self.width), even(self.height))
    }

    pub fn compose(&self, timeline: &Timeline) -> Result<MediaComposition> {
        ensure!(
            timeline.duration > 0,
            "Restore a sentence before previewing or rendering"
        );
        ensure!(
            timeline.kept().count() <= 512,
            "More than 512 clips. Use fewer cuts or split the project"
        );
        let (current, original) = open(&self.path)?;
        ensure!(
            current.source == self.source,
            "The source video changed. Reopen the matching original"
        );
        let composition = MediaComposition::new()?;
        let clips = composition.Clips()?;
        let total = original.OriginalDuration()?.Duration;
        for span in timeline.kept() {
            // MediaClip.Clone creates an independent clip. Rust's .clone()
            // would only duplicate a COM reference and share the trim points.
            let clip = original.Clone()?;
            clip.SetTrimTimeFromStart(ticks(span.source_in_ms))?;
            let tail = (total - ticks(span.source_out_ms).Duration).max(0);
            clip.SetTrimTimeFromEnd(TimeSpan { Duration: tail })?;
            clips.Append(&clip)?;
        }
        Ok(composition)
    }

    pub fn export(&self, doc: &Document, parent: &Path, render: &Arc<Render>) -> Result<PathBuf> {
        runtime(|| {
            ensure!(
                doc.source.as_ref() == Some(&self.source),
                "Attach the matching video first"
            );
            let composition = self.compose(&doc.timeline())?;
            let mut bundle = Bundle::reserve(parent)?;
            let path = bundle.reserve_movie()?;
            let size = self.size(1920);
            encode(&composition, &path, size, render)?;
            bundle.finish(doc)
        })
    }
}

pub fn thumbnail(composition: &MediaComposition, at: u64, size: (u32, u32)) -> Result<ColorImage> {
    let frame = composition
        .GetThumbnailAsync(
            ticks(at),
            size.0 as i32,
            size.1 as i32,
            VideoFramePrecision::NearestFrame,
        )?
        .join()?;
    let decoder = BitmapDecoder::CreateAsync(&frame)?.join()?;
    let pixels = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Rgba8,
            BitmapAlphaMode::Straight,
            &BitmapTransform::new()?,
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )?
        .join()?
        .DetachPixelData()?;
    let size = [
        decoder.PixelWidth()? as usize,
        decoder.PixelHeight()? as usize,
    ];
    ensure!(
        size[0] * size[1] * 4 == pixels.len(),
        "Unexpected preview frame format"
    );
    Ok(ColorImage::from_rgba_unmultiplied(size, &pixels))
}

fn encode(
    composition: &MediaComposition,
    path: &Path,
    size: (u32, u32),
    render: &Arc<Render>,
) -> Result<()> {
    ensure!(!render.cancel.load(Ordering::Relaxed), "Render canceled");
    let profile = MediaEncodingProfile::CreateMp4(VideoEncodingQuality::HD1080p)?;
    let properties = profile.Video()?;
    properties.SetWidth(size.0)?;
    properties.SetHeight(size.1)?;
    properties.SetBitrate((size.0 * size.1 * 5).clamp(1_000_000, 12_000_000))?;
    let output = storage(path)?;
    let operation = composition.RenderToFileWithProfileAsync(
        &output,
        MediaTrimmingPreference::Precise,
        &profile,
    )?;
    let progress = render.clone();
    operation.SetProgress(
        &AsyncOperationProgressHandler::<TranscodeFailureReason, f64>::new(move |_, value| {
            progress
                .percent
                .store((*value as u32).min(100), Ordering::Relaxed);
            Ok(())
        }),
    )?;
    let mut canceled = false;
    while operation.Status()? == AsyncStatus::Started {
        if !canceled && render.cancel.load(Ordering::Relaxed) {
            operation.Cancel()?;
            canceled = true;
        }
        thread::sleep(Duration::from_millis(60));
    }
    ensure!(!render.cancel.load(Ordering::Relaxed), "Render canceled");
    match operation
        .GetResults()
        .context("Windows could not encode this video")?
    {
        TranscodeFailureReason::None => (),
        TranscodeFailureReason::CodecNotFound => {
            bail!("H.264/AAC encoding is unavailable. Check Windows media features")
        }
        TranscodeFailureReason::InvalidProfile => {
            bail!("Windows does not support this output size or profile")
        }
        other => bail!("Windows could not finish the render (code {})", other.0),
    }
    ensure!(
        fs::metadata(path)?.len() > 0,
        "Windows produced an empty video"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{edit::Pauses, files::TestDir};
    use windows::UI::Color;

    fn scene(path: &Path) -> Result<()> {
        let composition = MediaComposition::new()?;
        for (rgb, duration) in [
            ([255, 0, 0], 1000),
            ([0, 255, 0], 1000),
            ([0, 0, 255], 3000),
        ] {
            let color = Color {
                A: 255,
                R: rgb[0],
                G: rgb[1],
                B: rgb[2],
            };
            composition
                .Clips()?
                .Append(&MediaClip::CreateFromColor(color, ticks(duration))?)?;
        }
        fs::File::create_new(path)?;
        encode(&composition, path, (320, 180), &Arc::default())
    }

    #[test]
    fn real_color_video_cuts_preview_and_mp4_export() -> Result<()> {
        let root = TestDir::new("colors");
        let input = root.0.join("colors.mp4");
        runtime(|| scene(&input))?;
        let source = fs::read(&input)?;
        let movie = probe(&input)?;
        let mut doc = Document::import(include_str!(r"fixtures\scene.srt"))?;
        doc.attach(movie.source.clone())?;
        doc.lines[1].removed = true;
        doc.pauses = Pauses {
            enabled: true,
            ..Pauses::default()
        };
        let timeline = doc.timeline();
        runtime(|| {
            let composition = movie.compose(&timeline)?;
            let red = thumbnail(&composition, 500, (160, 90))?;
            let blue = thumbnail(&composition, 1500, (160, 90))?;
            assert!(red[(80, 45)].r() > 200 && blue[(80, 45)].b() > 200);
            Ok(())
        })?;
        let out = movie.export(&doc, &root.0, &Arc::default())?;
        let output = probe(&out.join("video.mp4"))?;
        assert!(output.source.duration_ms.abs_diff(timeline.duration) < 150);
        let mut captions = files::load(&out.join("video.srt"))?;
        captions.attach(output.source.clone())?;
        runtime(|| {
            let encoded = output.compose(&captions.timeline())?;
            let frame = thumbnail(&encoded, 1500, (160, 90))?;
            assert!(frame[(80, 45)].b() > 200);
            Ok(())
        })?;
        assert_eq!(
            files::load(&out.join("edits.cut.json"))?.timeline(),
            timeline
        );
        assert_eq!(files::load(&out.join("video.vtt"))?.lines.len(), 2);
        let canceled = Arc::new(Render::default());
        canceled.cancel.store(true, Ordering::Relaxed);
        assert!(movie.export(&doc, &root.0, &canceled).is_err());
        assert_eq!(fs::read_dir(&root.0)?.count(), 2);
        assert_eq!(fs::read(input)?, source);
        Ok(())
    }
}
