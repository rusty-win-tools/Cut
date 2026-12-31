use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rusty_cut_engine::{
    edit::{Document, Source, Timeline},
    files::{self, Bundle},
    transcript::MAX_DURATION,
};
use serde_json::{Value, json};
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};
use windows::{
    Foundation::TimeSpan,
    Media::{
        Editing::{MediaClip, MediaComposition, MediaTrimmingPreference, VideoFramePrecision},
        MediaProperties::{MediaEncodingProfile, VideoEncodingQuality},
        Transcoding::TranscodeFailureReason,
    },
    Storage::{StorageFile, Streams::DataReader},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::HSTRING,
};
use windows_future::{AsyncOperationProgressHandler, AsyncStatus};

#[derive(Clone)]
pub struct Video {
    pub path: PathBuf,
    pub source: Source,
    pub width: u32,
    pub height: u32,
    pub frame_ms: f64,
}

#[derive(Default)]
pub struct Progress {
    pub stop: AtomicBool,
    pub percent: AtomicU32,
}

fn apartment<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    struct Runtime;
    impl Drop for Runtime {
        fn drop(&mut self) {
            unsafe { RoUninitialize() }
        }
    }
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
    let _runtime = Runtime;
    work()
}

pub fn local(path: &Path) -> Result<()> {
    ensure!(
        crate::store::local(path),
        "Choose an ordinary local drive path"
    );
    files::local(path)?;
    // Do not hydrate an offline placeholder or follow an ancestor junction to a share.
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        if matches!(component, Component::Normal(_)) {
            let attributes = fs::symlink_metadata(&current)?.file_attributes();
            ensure!(
                attributes & (0x400 | 0x1000 | 0x40000 | 0x400000) == 0,
                "Choose a local path without links or cloud placeholders"
            );
        } else {
            ensure!(
                matches!(component, Component::Prefix(_) | Component::RootDir),
                "Use a full local path without parent components"
            );
        }
    }
    let resolved =
        fs::canonicalize(path).context("Choose an existing file or folder on this PC")?;
    ensure!(
        matches!(resolved.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))),
        "Network and device paths are not supported"
    );
    Ok(())
}

fn storage(path: &Path) -> Result<StorageFile> {
    local(path)?;
    StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?
        .join()
        .context("Windows cannot open this file")
}

fn inspect(path: &Path) -> Result<(Video, MediaClip)> {
    ensure!(
        files::MOVIES.contains(&files::extension(path).as_str()),
        "Choose a local video"
    );
    let file = storage(path)?;
    let metadata = fs::metadata(path)?;
    ensure!(
        metadata.is_file() && (1..=512 * 1024u64.pow(3)).contains(&metadata.len()),
        "Choose a non-empty video up to 512 GiB"
    );
    let clip = MediaClip::CreateFromFileAsync(&file)?
        .join()
        .context("Cannot decode this video. Try H.264/AAC MP4")?;
    let ticks = clip.OriginalDuration()?.Duration;
    ensure!(
        ticks > 0 && ticks <= MAX_DURATION as i64 * 10_000,
        "Choose a video up to seven days long"
    );
    let properties = clip
        .GetVideoEncodingProperties()
        .context("Choose a file containing video")?;
    let (width, height) = (properties.Width()?, properties.Height()?);
    ensure!(width > 0 && height > 0, "The video contains no frames");
    let rate = properties.FrameRate()?;
    let step = 1000. * rate.Denominator()? as f64 / rate.Numerator()? as f64;
    let frame_ms = if (1.0..=1000.).contains(&step) {
        step
    } else {
        1000. / 30.
    };
    let source = Source {
        file_name: path
            .file_name()
            .context("Missing video filename")?
            .to_string_lossy()
            .into_owned(),
        bytes: metadata.len(),
        duration_ms: (ticks as u64).div_ceil(10_000),
    };
    Ok((
        Video {
            path: path.to_owned(),
            source,
            width,
            height,
            frame_ms,
        },
        clip,
    ))
}

impl Video {
    pub fn open(path: &Path) -> Result<Self> {
        apartment(|| Ok(inspect(path)?.0))
    }

    pub(super) fn size(&self, edge: u32) -> (u32, u32) {
        let scale = (edge as f64 / self.width.max(self.height) as f64).min(1.);
        let even = |n: u32| ((n as f64 * scale).round() as u32 & !1).max(2);
        (even(self.width), even(self.height))
    }

    fn check(&self, doc: &Document, timeline: &Timeline) -> Result<MediaClip> {
        ensure!(
            timeline.duration > 0,
            "Restore a sentence before previewing or rendering"
        );
        ensure!(
            timeline.kept().count() <= 512,
            "More than 512 clips. Use fewer cuts or split the project"
        );
        let (now, clip) = inspect(&self.path)?;
        ensure!(
            self.source == now.source && doc.source.as_ref() == Some(&now.source),
            "The video changed. Reattach the matching original"
        );
        Ok(clip)
    }

    pub fn preview(&self, doc: &Document, timeline: &Timeline) -> Result<Value> {
        apartment(|| {
            self.check(doc, timeline)?;
            let (width, height) = self.size(1280);
            Ok(
                json!({"path":self.path,"width":width,"height":height,"duration":timeline.duration,"spans":timeline.kept().collect::<Vec<_>>()}),
            )
        })
    }

    pub fn frame(&self, doc: &Document, timeline: &Timeline, at: u64) -> Result<String> {
        let source = timeline
            .source_at(at)
            .context("Choose a time in the edited timeline")?;
        apartment(|| {
            let (latest, original) = inspect(&self.path)?;
            ensure!(
                self.source == latest.source && doc.source.as_ref() == Some(&latest.source),
                "Reattach the matching original before viewing a frame"
            );
            let composition = MediaComposition::new()?;
            composition.Clips()?.Append(&original)?;
            let (width, height) = self.size(960);
            let stream = composition
                .GetThumbnailAsync(
                    TimeSpan {
                        Duration: source as i64 * 10_000,
                    },
                    width as i32,
                    height as i32,
                    VideoFramePrecision::NearestFrame,
                )?
                .join()?;
            let size = stream.Size()?;
            ensure!(
                (1..=8_388_608).contains(&size),
                "Unexpected still frame size"
            );
            let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
            ensure!(
                reader.LoadAsync(size as u32)?.join()? == size as u32,
                "Incomplete preview image"
            );
            let mut bytes = vec![0; size as usize];
            reader.ReadBytes(&mut bytes)?;
            Ok(STANDARD.encode(bytes))
        })
    }

    pub fn render(
        &self,
        doc: &Document,
        folder: &Path,
        progress: &Arc<Progress>,
    ) -> Result<PathBuf> {
        apartment(|| {
            let timeline = doc.timeline();
            let source = self.check(doc, &timeline)?;
            let duration = source.OriginalDuration()?.Duration;
            let movie = MediaComposition::new()?;
            for span in timeline.kept() {
                ensure!(!progress.stop.load(Relaxed), "Render cancelled");
                let clip = source.Clone()?;
                clip.SetTrimTimeFromStart(TimeSpan {
                    Duration: span.source_in_ms as i64 * 10_000,
                })?;
                clip.SetTrimTimeFromEnd(TimeSpan {
                    Duration: (duration - span.source_out_ms as i64 * 10_000).max(0),
                })?;
                movie.Clips()?.Append(&clip)?;
            }
            let profile = MediaEncodingProfile::CreateMp4(VideoEncodingQuality::HD1080p)?;
            let (w, h) = self.size(1920);
            let video = profile.Video()?;
            video.SetWidth(w)?;
            video.SetHeight(h)?;
            video.SetBitrate((w * h * 5).clamp(1_000_000, 12_000_000))?;
            local(folder)?;
            let mut bundle = Bundle::reserve(folder)?;
            let path = bundle.reserve_movie()?;
            {
                let output = storage(&path)?;
                let action = movie.RenderToFileWithProfileAsync(
                    &output,
                    MediaTrimmingPreference::Precise,
                    &profile,
                )?;
                let update = Arc::clone(progress);
                action.SetProgress(
                    &AsyncOperationProgressHandler::<TranscodeFailureReason, f64>::new(
                        move |_, percent| {
                            update.percent.store((*percent as u32).min(100), Relaxed);
                            Ok(())
                        },
                    ),
                )?;
                while action.Status()? == AsyncStatus::Started {
                    if progress.stop.load(Relaxed) {
                        let _ = action.Cancel();
                        let _ = action.join();
                        bail!("Render cancelled");
                    }
                    thread::sleep(Duration::from_millis(60));
                }
                match action
                    .GetResults()
                    .context("Windows could not finish encoding the video")?
                {
                    TranscodeFailureReason::None => {}
                    TranscodeFailureReason::CodecNotFound => {
                        bail!("Windows H.264/AAC codecs are unavailable")
                    }
                    TranscodeFailureReason::InvalidProfile => {
                        bail!("This output size or profile is not supported")
                    }
                    reason => bail!("Windows render failed (code {})", reason.0),
                }
            }
            ensure!(!progress.stop.load(Relaxed), "Render cancelled");
            ensure!(
                fs::metadata(&path)?.len() > 0,
                "No output frames were encoded"
            );
            let verified = inspect(&path)?.0;
            ensure!(
                verified.source.duration_ms.abs_diff(timeline.duration) <= 500,
                "Encoded duration does not match the edit. The incomplete export was discarded."
            );
            ensure!(!progress.stop.load(Relaxed), "Render cancelled");
            bundle.finish(doc)
        })
    }
}
