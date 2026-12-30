use crate::{
    edit::Timeline,
    media::{Movie, runtime, thumbnail, ticks},
};
use anyhow::{Context, Result, ensure};
use pulse_ui::{Latest, egui};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Graphics::{DirectX::DirectXPixelFormat, Imaging::SoftwareBitmap},
    Media::{
        Core::MediaSource,
        Editing::MediaComposition,
        Playback::{MediaPlaybackState, MediaPlayer},
        VideoFrame,
    },
    Storage::Streams::{Buffer, DataReader},
};

pub struct Frame {
    pub position: u64,
    pub image: egui::ColorImage,
    pub playing: bool,
}

pub struct Preview {
    requests: mpsc::Sender<(u64, u64, bool)>,
    revision: Arc<AtomicU64>,
    frames: Arc<Latest<(u64, Result<Frame>)>>,
}

impl Preview {
    pub fn new(ctx: &egui::Context, movie: Movie, time: Timeline) -> Result<Self> {
        let (requests, rx) = mpsc::channel();
        let preview = Self {
            requests,
            revision: Arc::default(),
            frames: Latest::new(ctx),
        };
        let frames = preview.frames.clone();
        let revision = preview.revision.clone();
        thread::Builder::new()
            .name("Cut preview".into())
            .spawn(move || {
                let work = runtime(|| {
                    let composition = movie.compose(&time)?;
                    let size = movie.size(640);
                    while let Ok((rev, at, play)) = rx.recv() {
                        let current = || revision.load(Ordering::Relaxed) == rev;
                        if !current() {
                            continue;
                        }
                        let mut position = at;
                        let result = if play {
                            playback(&composition, at, size, false, current, |frame| {
                                position = frame.position;
                                frames.post((rev, Ok(frame)));
                            })
                            .context("Playback unavailable. Pause and scrub to check frames")
                        } else {
                            Ok(())
                        };
                        if current() {
                            let last = result.and_then(|()| {
                                let position = position.min(time.duration.saturating_sub(1));
                                Ok(Frame {
                                    position,
                                    image: thumbnail(&composition, position, size)?,
                                    playing: false,
                                })
                            });
                            frames.post((rev, last));
                        }
                    }
                    Ok(())
                });
                if let Err(error) = work {
                    frames.post((revision.load(Ordering::Relaxed), Err(error)));
                }
            })?;
        Ok(preview)
    }

    pub fn seek(&self, position: u64, play: bool) -> Result<()> {
        let revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        self.requests
            .send((revision, position, play))
            .context("Reopen the timeline to retry preview")
    }

    pub fn take(&self) -> Option<Result<Frame>> {
        self.frames.take().and_then(|(rev, value)| {
            (rev == self.revision.load(Ordering::Relaxed)).then_some(value)
        })
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }
}

struct Player(MediaPlayer);

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

fn playback(
    composition: &MediaComposition,
    at: u64,
    (width, height): (u32, u32),
    muted: bool,
    current: impl Fn() -> bool,
    mut show: impl FnMut(Frame),
) -> Result<()> {
    let player = Player(MediaPlayer::new()?);
    player.0.SetAutoPlay(false)?;
    player.0.SetIsMuted(muted)?;
    player.0.SetIsVideoFrameServerEnabled(true)?;
    let stream = composition.GeneratePreviewMediaStreamSource(width as i32, height as i32)?;
    let source = MediaSource::CreateFromMediaStreamSource(&stream)?;
    player.0.SetSource(&source)?;
    let session = player.0.PlaybackSession()?;
    let frame = VideoFrame::CreateAsDirect3D11SurfaceBacked(
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        width as i32,
        height as i32,
    )?;
    let surface = frame.Direct3DSurface()?;
    let buffer = Buffer::Create(width * height * 4)?;
    let mut pixels = vec![0; width as usize * height as usize * 4];
    let mut last_frame = Instant::now();
    while session.PlaybackState()? != MediaPlaybackState::Paused {
        if !current() {
            return Ok(());
        }
        ensure!(
            last_frame.elapsed().as_secs() < 10,
            "Windows could not load the preview stream"
        );
        thread::sleep(Duration::from_millis(20));
    }
    if !current() {
        return Ok(());
    }
    session.SetPosition(ticks(at))?;
    player.0.Play()?;
    let mut last_position = None;
    while current() {
        let state = session.PlaybackState()?;
        if state == MediaPlaybackState::Playing {
            let position = session.Position()?.Duration.max(0) as u64 / 10_000;
            player.0.CopyFrameToVideoSurface(&surface)?;
            let bitmap = SoftwareBitmap::CreateCopyFromSurfaceAsync(&surface)?.join()?;
            bitmap.CopyToBuffer(&buffer)?;
            DataReader::FromBuffer(&buffer)?.ReadBytes(&mut pixels)?;
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
            show(Frame {
                position,
                image: egui::ColorImage::from_rgba_unmultiplied(
                    [width as usize, height as usize],
                    &pixels,
                ),
                playing: true,
            });
            if last_position != Some(position) {
                last_position = Some(position);
                last_frame = Instant::now();
            }
        } else if last_position.is_some()
            && matches!(state, MediaPlaybackState::Paused | MediaPlaybackState::None)
        {
            break;
        }
        ensure!(
            last_frame.elapsed().as_secs() < 10,
            "The preview stream stalled"
        );
        thread::sleep(Duration::from_millis(40));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{edit::Document, media::probe};
    use std::cell::Cell;

    #[test]
    fn muted_playback_uses_the_edited_stream() -> Result<()> {
        let movie = probe(&std::env::current_dir()?.join(r"src\fixtures\scene.mp4"))?;
        let mut doc = Document::import(include_str!(r"fixtures\scene.srt"))?;
        doc.attach(movie.source.clone())?;
        doc.lines[1].removed = true;
        runtime(|| {
            let composition = movie.compose(&doc.timeline())?;
            let blue = Cell::new(false);
            playback(
                &composition,
                1400,
                (160, 90),
                true,
                || !blue.get(),
                |frame| blue.set(frame.position >= 1400 && frame.image[(80, 45)].b() > 200),
            )?;
            ensure!(blue.get(), "Playback did not cross the removed green shot");
            Ok(())
        })
    }
}
