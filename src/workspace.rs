use anyhow::{Result, bail, ensure};
use cut::{
    edit::{Document, Editor},
    files::{self, CAPTIONS, MOVIES, Save},
    media::{self, Movie, Render},
};
use pulse_ui::{TextFilter, egui};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
};

#[derive(Default)]
pub struct Inputs {
    captions: Option<PathBuf>,
    video: Option<PathBuf>,
}

impl Inputs {
    pub fn from_paths(paths: Vec<PathBuf>) -> Result<Self> {
        let mut inputs = Self::default();
        for path in paths {
            let ext = files::extension(&path);
            if CAPTIONS.contains(&ext.as_str()) && inputs.captions.is_none() {
                inputs.captions = Some(path);
            } else if MOVIES.contains(&ext.as_str()) && inputs.video.is_none() {
                inputs.video = Some(path);
            } else {
                bail!("Drop one SRT, VTT or Cut JSON file and/or one local video");
            }
        }
        ensure!(
            inputs.captions.is_some() || inputs.video.is_some(),
            "Choose a file"
        );
        Ok(inputs)
    }

    pub fn replaces_transcript(&self) -> bool {
        self.captions.is_some()
    }

    pub fn load(self, current: Option<Movie>) -> Result<Done> {
        let selected = self.video.as_deref().map(media::probe).transpose()?;
        let Some(path) = self.captions else {
            return Ok(Done::Movie(selected.unwrap()));
        };
        let mut doc = files::load(&path)?;
        let mut movie = selected;
        if let Some(chosen) = &movie {
            doc.attach(chosen.source.clone())?;
        } else if let Some(existing) = current
            && doc.attach(existing.source.clone()).is_ok()
        {
            movie = Some(existing);
        }
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        Ok(Done::Open(Box::new(Workspace::new(name, doc)), movie))
    }
}

pub struct Workspace {
    pub title: String,
    pub editor: Editor,
    pub query: String,
    pub removed_only: bool,
    pub rows: Vec<usize>,
}

impl Workspace {
    pub fn new(title: String, document: Document) -> Self {
        Self {
            title,
            rows: (0..document.lines.len()).collect(),
            editor: Editor::new(document),
            query: String::new(),
            removed_only: false,
        }
    }

    pub fn filter(&mut self) {
        let mut filter = TextFilter::new(self.query.trim());
        self.rows.clear();
        self.rows.extend(
            self.editor
                .doc
                .lines
                .iter()
                .enumerate()
                .filter(|(_, line)| {
                    (!self.removed_only || line.removed)
                        && (filter.matches(&line.text) || filter.matches(&line.original))
                })
                .map(|(i, _)| i),
        );
    }
}

pub enum Done {
    Open(Box<Workspace>, Option<Movie>),
    Movie(Movie),
    Saved(Save, PathBuf),
    Rendered(PathBuf),
}

pub struct Job {
    pub message: &'static str,
    pub result: mpsc::Receiver<Result<Done>>,
    pub render: Option<Arc<Render>>,
}

impl Job {
    pub fn start(
        ctx: &egui::Context,
        message: &'static str,
        render: Option<Arc<Render>>,
        work: impl FnOnce() -> Result<Done> + Send + 'static,
    ) -> Result<Self> {
        let (send, result) = mpsc::channel();
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("Cut file worker".into())
            .spawn(move || {
                let _ = send.send(work());
                ctx.request_repaint();
            })?;
        Ok(Self {
            message,
            result,
            render,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cut::edit::{Change, PartEdit};

    #[test]
    fn filtering_finds_removed_original_and_corrected_text() {
        let mut w = Workspace::new(
            "Scene".into(),
            Document::import(include_str!(r"fixtures\scene.vtt")).unwrap(),
        );
        w.editor.toggle(1, true);
        let mut draft = PartEdit::from(&w.editor.doc.lines[1]);
        draft.text = "An emerald panel".into();
        w.editor.edit(Change::Part(1, draft));
        w.removed_only = true;
        for query in ["green", "EMERALD"] {
            w.query = query.into();
            w.filter();
            assert_eq!(w.rows, [1]);
        }
        w.editor.history(false);
        w.filter();
        assert!(w.rows.is_empty());
        assert!(Inputs::from_paths(vec!["one.srt".into(), "two.vtt".into()]).is_err());
    }
}
