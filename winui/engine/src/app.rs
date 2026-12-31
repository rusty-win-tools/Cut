#[path = "render.rs"]
mod render;

use anyhow::{Context, Result, bail, ensure};
use render::{Progress, Video};
use rusty_cut_engine::{
    edit::{Action, Change, Editor, PartEdit, Pauses, Timeline},
    files::{self, Save},
    transcript::{clock, valid_text},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering::Relaxed},
    thread::{self, JoinHandle},
};

const PAGE: usize = 200;

#[derive(Default)]
pub struct Engine {
    editor: Option<Editor>,
    movie: Option<Video>,
    title: String,
    job: Option<Job>,
}

struct Job {
    progress: Arc<Progress>,
    worker: JoinHandle<Result<PathBuf>>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.progress.stop.store(true, Relaxed);
            let _ = job.worker.join();
        }
    }
}

fn output(request: &Value) -> Result<&Path> {
    let folder = Path::new(
        request["folder"]
            .as_str()
            .context("Choose a local output folder")?,
    );
    render::local(folder)?;
    ensure!(folder.is_dir(), "Choose a folder");
    Ok(folder)
}

fn overview(timeline: &Timeline, source_duration: u64) -> String {
    const BINS: usize = 720;
    let mut bins = ['K'; BINS];
    for span in &timeline.spans {
        if span.action == Action::Keep {
            continue;
        }
        let start = span.source_in_ms * BINS as u64 / source_duration;
        let end = (span.source_out_ms * BINS as u64).div_ceil(source_duration);
        for bin in &mut bins[start as usize..end as usize] {
            if span.action == Action::Cut {
                *bin = 'C';
            } else if *bin != 'C' {
                *bin = 'P';
            }
        }
    }
    bins.into_iter().collect()
}

impl Engine {
    fn editing(&self) -> Result<&Editor> {
        self.editor
            .as_ref()
            .context("Open captions or a Cut project first")
    }

    fn video(&self) -> Result<&Video> {
        self.movie
            .as_ref()
            .context("Attach the matching local video first")
    }

    fn state(&self) -> Value {
        let movie = self.movie.as_ref().map(|movie| json!({
            "file_name":movie.source.file_name, "bytes":movie.source.bytes,
            "width":movie.width, "height":movie.height,"duration":clock(movie.source.duration_ms),
            "exportSize":movie.size(1920)
        }));
        let Some(editor) = &self.editor else {
            return json!({"loaded":false,"video":movie,"dirty":false});
        };
        json!({
            "loaded":true,"title":self.title,"video":movie,"expected":editor.doc.source,
            "dirty":editor.dirty, "undo":!editor.undo.is_empty(), "redo":!editor.redo.is_empty(),
            "parts":editor.doc.lines.len(),"pauses":editor.doc.pauses,
            "original":clock(editor.doc.duration()),"edited":clock(editor.time.duration),
            "removed":clock(editor.doc.duration()-editor.time.duration),
            "cuts":editor.time.cut_count,"gaps":editor.time.pause_count,
            "kept":editor.time.kept().count(),"duration":editor.time.duration,
            "frameMs":self.movie.as_ref().map(|m|m.frame_ms),
            "overview":overview(&editor.time, editor.doc.duration())
        })
    }

    fn review(&self, paths: &[PathBuf]) -> Result<Value> {
        ensure!(
            (1..=2).contains(&paths.len()),
            "Choose one video, one transcript/project, or a pair"
        );
        let (mut captions, mut video) = (None, None);
        for path in paths {
            render::local(path)?;
            let metadata = fs::metadata(path)?;
            ensure!(
                metadata.is_file() && metadata.len() > 0,
                "Choose non-empty files, not folders"
            );
            let ext = files::extension(path);
            if files::MOVIES.contains(&ext.as_str()) {
                ensure!(video.replace(path).is_none(), "Choose only one video");
            } else {
                ensure!(
                    files::CAPTIONS.contains(&ext.as_str()) && captions.replace(path).is_none(),
                    "Choose only one SRT, VTT or Cut project, optionally with a video"
                );
            }
        }
        let mut doc = captions.map(|path| files::load(path)).transpose()?;
        if let Some(path) = video {
            let movie = Video::open(path)?;
            if let Some(doc) = &mut doc {
                doc.attach(movie.source)?;
            } else if let Some(editor) = &self.editor {
                let mut check = editor.doc.clone();
                check.attach(movie.source)?;
            }
        } else if self.editor.is_none()
            && let (Some(doc), Some(movie)) = (&mut doc, &self.movie)
        {
            doc.attach(movie.source.clone())?;
        }
        Ok(json!({"document":captions,"video":video}))
    }

    fn poll(&mut self) -> Result<Value> {
        let job = self.job.as_ref().context("No export in progress")?;
        if !job.worker.is_finished() {
            return Ok(json!({"done":false,"percent":job.progress.percent.load(Relaxed)}));
        }
        let job = self.job.take().unwrap();
        let result = job
            .worker
            .join()
            .map_err(|_| anyhow::anyhow!("The renderer stopped unexpectedly"))?;
        if result.is_err() && job.progress.stop.load(Relaxed) {
            return Ok(json!({"done":true,"cancelled":true}));
        }
        let path = result?;
        if let Some(editor) = &mut self.editor {
            editor.dirty = false;
        }
        Ok(json!({"done":true,"cancelled":false,"path":path,"state":self.state()}))
    }

    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        let op = request["op"].as_str().context("Choose an edit")?;
        if op == "progress" {
            return self.poll();
        }
        if op == "cancel" {
            if let Some(job) = &self.job {
                job.progress.stop.store(true, Relaxed);
            }
            return Ok(json!(true));
        }
        ensure!(
            self.job.is_none(),
            "Finish or cancel the active render before editing"
        );
        if matches!(op, "new" | "open") {
            ensure!(
                self.editor.as_ref().is_none_or(|e| !e.dirty) || request["confirmed"] == true,
                "Confirm before discarding the current edits"
            );
        }
        let path = || -> Result<&Path> {
            let path = Path::new(request["path"].as_str().context("Choose a local file")?);
            render::local(path)?;
            ensure!(path.is_file(), "Choose a regular file");
            Ok(path)
        };
        let index = || {
            request["index"]
                .as_u64()
                .map(|n| n as usize)
                .context("Select a transcript part")
        };
        let offset = request["offset"].as_u64().unwrap_or_default() as usize;
        match op {
            "state" => {}
            "review_input" => {
                let paths: Vec<PathBuf> = serde_json::from_value(request["paths"].clone())?;
                return self.review(&paths);
            }
            "new" => {
                self.editor = None;
                self.movie = None;
                self.title.clear();
            }
            "open" => {
                let path = path()?;
                let mut doc = files::load(path)?;
                if let Some(video) = request["video"].as_str() {
                    let movie = Video::open(Path::new(video))?;
                    doc.attach(movie.source.clone())?;
                    self.movie = Some(movie);
                } else if self.editor.is_none() {
                    if let Some(movie) = &self.movie {
                        doc.attach(movie.source.clone())?;
                    }
                } else {
                    self.movie = None;
                }
                self.editor = Some(Editor::new(doc));
                self.title = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
            }
            "attach" => {
                let movie = Video::open(path()?)?;
                if let Some(editor) = &mut self.editor {
                    let had_reference = editor.doc.source.is_some();
                    editor.doc.attach(movie.source.clone())?;
                    editor.time = editor.doc.timeline();
                    editor.dirty |= !had_reference;
                }
                self.movie = Some(movie);
            }
            "search" => {
                let editor = self.editing()?;
                let query = request["query"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_lowercase();
                let cut_only = request["cut_only"] == true;
                let mut rows = Vec::new();
                let mut total = 0;
                for (i, line) in editor.doc.lines.iter().enumerate() {
                    if cut_only && !line.removed {
                        continue;
                    }
                    if !query.is_empty()
                        && !line.text.to_lowercase().contains(&query)
                        && !line.original.to_lowercase().contains(&query)
                    {
                        continue;
                    }
                    if total >= offset && rows.len() < PAGE {
                        let gap = if i == 0 {
                            0
                        } else {
                            line.start_ms - editor.doc.lines[i - 1].end_ms
                        };
                        rows.push(json!({"index":i,"time":clock(line.start_ms),"end":clock(line.end_ms),"output":editor.time.starts[i],"outputTime":clock(editor.time.starts[i]),"gap":gap,"part":line}));
                    }
                    total += 1;
                }
                return Ok(json!({"rows":rows,"total":total,"size":PAGE}));
            }
            "map" => {
                let timeline = &self.editing()?.time;
                let rows = timeline.spans.iter().skip(offset).take(PAGE).map(|span|json!({
                    "action":span.action,"from":clock(span.source_in_ms),"to":clock(span.source_out_ms),
                    "start":clock(span.output_in_ms),"end":clock(span.output_out_ms),"ms":span.output_in_ms,
                })).collect::<Vec<_>>();
                return Ok(json!({"rows":rows,"total":timeline.spans.len(),"size":PAGE}));
            }
            "clock" | "frame" | "join" => {
                let editor = self.editing()?;
                let mut output = request["position"]
                    .as_u64()
                    .context("Select an output time")?;
                ensure!(
                    output < editor.time.duration,
                    "Choose a time within the edited timeline"
                );
                if op == "join" {
                    let mut joins = editor
                        .time
                        .spans
                        .iter()
                        .filter(|s| s.action != Action::Keep)
                        .map(|s| s.output_in_ms.min(editor.time.duration - 1));
                    output = match request["direction"].as_str() {
                        Some("next") => joins
                            .find(|&at| at > output)
                            .context("Already at the last join")?,
                        Some("previous") => joins
                            .rfind(|&at| at < output)
                            .context("Already at the first join")?,
                        _ => bail!("Choose previous or next join"),
                    };
                }
                let input = editor
                    .time
                    .source_at(output)
                    .context("Time outside the edited video")?;
                let text = editor.doc.at(input).map_or("", |line| line.text.as_str());
                let frame = if op != "clock" {
                    self.movie
                        .as_ref()
                        .map(|movie| movie.frame(&editor.doc, &editor.time, output))
                        .transpose()?
                } else {
                    None
                };
                return Ok(
                    json!({"source":clock(input),"output":clock(output),"caption":text,"position":output,"image":frame}),
                );
            }
            "toggle" | "update" | "restore" | "pauses" | "undo" | "redo" => {
                let editor = self.editor.as_mut().context("Open a transcript first")?;
                match op {
                    "undo" | "redo" => editor.history(op == "redo"),
                    "pauses" => {
                        let pauses: Pauses = serde_json::from_value(request["settings"].clone())?;
                        ensure!(
                            (500..=30_000).contains(&pauses.threshold_ms)
                                && pauses.retain_ms < pauses.threshold_ms,
                            "Choose a threshold of 500–30,000 ms and keep less than the threshold"
                        );
                        if pauses != editor.doc.pauses {
                            editor.edit(Change::Pauses(pauses));
                        }
                    }
                    _ => {
                        let i = index()?;
                        let line = editor
                            .doc
                            .lines
                            .get(i)
                            .context("Part is outside the transcript")?;
                        if op == "toggle" {
                            editor.toggle(i, request["sentence"] == true);
                        } else {
                            let mut change = PartEdit::from(line);
                            if op == "restore" {
                                change.text.clone_from(&line.original);
                            } else {
                                let text = request["text"]
                                    .as_str()
                                    .context("Enter the corrected caption")?
                                    .trim();
                                ensure!(
                                    valid_text(text),
                                    "Enter a single line of 1–4096 characters"
                                );
                                change.text = text.into();
                                change.preserve_gap = request["protect"] == true;
                            }
                            if change != PartEdit::from(line) {
                                editor.edit(Change::Part(i, change));
                            }
                        }
                    }
                }
            }
            "save" => {
                let save = match request["format"].as_str() {
                    Some("project") => Save::Project,
                    Some("srt") => Save::Srt,
                    Some("vtt") => Save::Vtt,
                    _ => bail!("Choose project, SRT or WebVTT"),
                };
                let folder = output(request)?;
                let name = request["name"]
                    .as_str()
                    .context("Name your new file")?
                    .trim();
                ensure!(
                    !name.is_empty()
                        && !name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
                        && !name.ends_with('.')
                        && !name.chars().any(char::is_control),
                    "Enter a filename without a folder"
                );
                let ext = if save == Save::Project {
                    "cut.json"
                } else {
                    save.ext()
                };
                let target = folder.join(format!("{name}.{ext}"));
                let editor = self.editor.as_mut().context("Open a transcript first")?;
                if save != Save::Project {
                    ensure!(
                        editor.time.cut_count < editor.doc.lines.len(),
                        "Restore a caption before exporting a track"
                    );
                }
                save.write(&target, &editor.doc)?;
                if save == Save::Project {
                    self.title = format!("{name}.cut.json");
                    editor.dirty = false;
                }
                return Ok(json!({"path":target,"state":self.state()}));
            }
            "preview" => {
                let editor = self.editing()?;
                return self.video()?.preview(&editor.doc, &editor.time);
            }
            "render" => {
                ensure!(request["confirmed"] == true, "Confirm the export first");
                let doc = self.editing()?.doc.clone();
                let video = self.video()?.clone();
                let folder = output(request)?.to_owned();
                let progress = Arc::new(Progress::default());
                let task = Arc::clone(&progress);
                let worker = thread::Builder::new()
                    .name("Render Cut".into())
                    .spawn(move || video.render(&doc, &folder, &task))?;
                self.job = Some(Job { progress, worker });
                return Ok(json!({"done":false}));
            }
            _ => bail!("Unknown Cut command"),
        }
        Ok(self.state())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    fn fixture(name: &str) -> Result<PathBuf> {
        Ok(std::path::absolute(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(r"..\..\src\fixtures")
                .join(name),
        )?)
    }

    #[test]
    fn render_transcript_and_reopen_without_opening_a_project_source() -> Result<()> {
        let root = tempfile::Builder::new()
            .prefix(".fixture-")
            .tempdir_in(std::path::absolute("src")?)?;
        let path = fixture("scene.mp4")?;
        let original = fs::read(&path)?;
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"attach","path":path}))?;
        engine.handle(&json!({"op":"open","path":fixture("scene.srt")?}))?;
        engine.handle(&json!({"op":"toggle","index":1,"sentence":true}))?;
        let edited = engine.handle(
            &json!({"op":"pauses","settings":{"enabled":true,"threshold_ms":1500,"retain_ms":300}}),
        )?;
        assert_eq!(edited["removed"], "00:00:02.200");
        let preview = engine.handle(&json!({"op":"preview"}))?;
        assert!(preview["duration"].as_u64().unwrap().abs_diff(2800) < 100);
        let join = engine.handle(&json!({"op":"join","position":0,"direction":"next"}))?;
        assert_eq!(join["position"], 1000);
        assert_eq!(join["source"], "00:00:02.000");
        assert!(join["image"].as_str().unwrap().len() > 300);
        assert_eq!(
            engine.handle(&json!({"op":"join","position":1350,"direction":"previous"}))?["position"],
            1150
        );
        assert_eq!(
            engine.handle(&json!({"op":"clock","position":1400}))?["caption"],
            "The sky is blue."
        );
        engine.handle(&json!({"op":"render","confirmed":true,"folder":root.path()}))?;
        let began = Instant::now();
        let dir = loop {
            let result = engine.handle(&json!({"op":"progress"}))?;
            if result["done"] == true {
                break PathBuf::from(result["path"].as_str().unwrap());
            }
            ensure!(
                began.elapsed() < Duration::from_secs(120),
                "Render timed out"
            );
            thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(fs::read_dir(&dir)?.count(), 4);
        let exported = Video::open(&dir.join("video.mp4"))?;
        assert_eq!(
            edited["video"]["exportSize"],
            json!([exported.width, exported.height])
        );
        assert!(exported.source.duration_ms.abs_diff(2800) < 200);
        let captions = files::load(&dir.join("video.vtt"))?;
        assert_eq!(captions.lines.len(), 2);
        assert_eq!(captions.lines[1].start_ms, 1300);
        let reopened = engine.handle(&json!({"op":"open","path":dir.join("edits.cut.json")}))?;
        assert!(reopened["video"].is_null());
        assert_eq!(reopened["cuts"], 1);
        assert!(
            engine
                .handle(&json!({"op":"render","confirmed":true,"folder":root.path()}))
                .is_err()
        );
        let pair =
            engine.handle(&json!({"op":"open","path":fixture("scene.srt")?,"video":path}))?;
        assert!(pair["video"].is_object());
        assert_eq!(pair["cuts"], 0);
        assert_eq!(fs::read(path)?, original);
        Ok(())
    }

    #[test]
    fn review_checks_the_whole_pair_without_replacing_a_draft() -> Result<()> {
        let mut app = Engine::default();
        let track = fixture("scene.srt")?;
        let video = fixture("scene.mp4")?;
        app.handle(&json!({"op":"open","path":track}))?;
        let original = app.handle(&json!({"op":"toggle","index":1}))?;
        let pair = app.handle(&json!({"op":"review_input","paths":[video,track]}))?;
        assert_eq!(pair["document"], json!(track));
        assert_eq!(pair["video"], json!(video));
        for paths in [
            json!([]),
            json!([track, track]),
            json!([video, video]),
            json!([track, video, track]),
            json!([track, r"\\server\file.mp4"]),
            json!([track, track.parent()]),
        ] {
            assert!(
                app.handle(&json!({"op":"review_input","paths":paths}))
                    .is_err()
            );
        }
        assert_eq!(app.handle(&json!({"op":"state"}))?, original);
        let result = app.handle(&json!({"op":"frame","position":260}))?;
        assert_eq!(result["caption"], "The lights are red.");
        assert!(result["image"].is_null());
        Ok(())
    }

    #[test]
    fn corrections_and_cut_flags_survive_invalid_edits_without_overwrite() -> Result<()> {
        let root = tempfile::Builder::new()
            .prefix(".fixture-")
            .tempdir_in(std::path::absolute("src")?)?;
        let mut app = Engine::default();
        app.handle(&json!({"op":"open","path":fixture("scene.vtt")?}))?;
        app.handle(&json!({"op":"update","index":1,"text":"Missing color","protect":true}))?;
        app.handle(&json!({"op":"toggle","index":1}))?;
        assert!(app.handle(&json!({"op":"open","path":fixture("scene.srt")?,"video":r"\\server\other.mp4","confirmed":true})).is_err());
        assert!(app.handle(&json!({"op":"toggle","index":100})).is_err());
        assert!(app.handle(&json!({"op":"new"})).is_err());
        let results = app.handle(&json!({"op":"search","query":"GREEN","cut_only":true}))?;
        assert_eq!(results["rows"][0]["part"]["text"], "Missing color");
        assert_eq!(app.handle(&json!({"op":"undo"}))?["cuts"], 0);
        let request = json!({"op":"save","name":"Session","format":"project","folder":root.path()});
        app.handle(&request)?;
        app.handle(&json!({"op":"redo"}))?;
        assert!(app.handle(&request).is_err());
        assert_eq!(
            files::load(&root.path().join("Session.cut.json"))?
                .timeline()
                .cut_count,
            0
        );
        Ok(())
    }
}
