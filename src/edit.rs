use crate::transcript::{self, Line, MAX_DURATION, MAX_LINES, clock, valid_text};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fmt::Write;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub file_name: String,
    pub bytes: u64,
    pub duration_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pauses {
    pub enabled: bool,
    pub threshold_ms: u64,
    pub retain_ms: u64,
}

impl Default for Pauses {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_ms: 1500,
            retain_ms: 300,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Document {
    pub source: Option<Source>,
    pub pauses: Pauses,
    pub lines: Vec<Line>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Action {
    Keep,
    Cut,
    Pause,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Span {
    pub action: Action,
    pub source_in_ms: u64,
    pub source_out_ms: u64,
    pub output_in_ms: u64,
    pub output_out_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Timeline {
    pub spans: Vec<Span>,
    pub starts: Vec<u64>,
    pub duration: u64,
    pub cut_count: usize,
    pub pause_count: usize,
}

impl Timeline {
    fn push(&mut self, action: Action, end: u64) {
        let start = self.spans.last().map_or(0, |s| s.source_out_ms);
        if start == end {
            return;
        }
        let output = self.duration;
        if action == Action::Keep {
            self.duration += end - start;
        }
        if let Some(previous) = self.spans.last_mut()
            && action == previous.action
        {
            previous.source_out_ms = end;
            previous.output_out_ms = self.duration;
        } else {
            self.spans.push(Span {
                action,
                source_in_ms: start,
                source_out_ms: end,
                output_in_ms: output,
                output_out_ms: self.duration,
            });
        }
    }

    pub fn source_at(&self, output: u64) -> Option<u64> {
        let i = self.spans.partition_point(|s| s.output_out_ms <= output);
        self.spans
            .get(i)
            .map(|s| s.source_in_ms + output - s.output_in_ms)
    }

    pub fn kept(&self) -> impl Iterator<Item = &Span> {
        self.spans.iter().filter(|s| s.action == Action::Keep)
    }
}

impl Document {
    pub fn import(text: &str) -> Result<Self> {
        Ok(Self {
            source: None,
            pauses: Pauses::default(),
            lines: transcript::parse(text)?,
        })
    }

    pub fn reopen(text: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Project {
            version: u32,
            document: Document,
        }
        let project: Project = serde_json::from_str(text).context("Not a Cut project")?;
        ensure!(
            project.version == 1,
            "Unsupported Cut project version {}",
            project.version
        );
        let doc = project.document;
        ensure!(
            (1..=MAX_LINES).contains(&doc.lines.len()),
            "Invalid project size"
        );
        let mut end = 0;
        let mut sentence = 0;
        for (i, line) in doc.lines.iter().enumerate() {
            ensure!(
                line.start_ms >= end
                    && line.end_ms > line.start_ms
                    && line.end_ms <= MAX_DURATION
                    && valid_text(&line.original)
                    && valid_text(&line.text)
                    && (1..=i + 1).contains(&line.cue)
                    && line.sentence > 0
                    && (sentence..=sentence + 1).contains(&line.sentence),
                "Invalid text, grouping or time at part {}",
                i + 1
            );
            end = line.end_ms;
            sentence = line.sentence;
        }
        if let Some(source) = &doc.source {
            ensure!(
                (end..=MAX_DURATION).contains(&source.duration_ms)
                    && (1..=1024).contains(&source.file_name.len())
                    && source.bytes > 0
                    && !source.file_name.contains(['\\', '/', ':', '\0']),
                "Invalid source reference"
            );
        }
        let p = doc.pauses;
        ensure!(
            (500..=30_000).contains(&p.threshold_ms) && p.retain_ms < p.threshold_ms,
            "Invalid pause length"
        );
        // A project is data. Only user-picked media can be opened, and the
        // derived source map is always rebuilt from validated cue boundaries.
        Ok(doc)
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        #[derive(Serialize)]
        struct Project<'a> {
            version: u32,
            document: &'a Document,
            source_map: Vec<Span>,
        }
        let bytes = serde_json::to_vec_pretty(&Project {
            version: 1,
            document: self,
            source_map: self.timeline().spans,
        })?;
        ensure!(
            bytes.len() <= crate::files::PROJECT_LIMIT,
            "Project exceeds the project file limit"
        );
        Ok(bytes)
    }

    pub fn last_end(&self) -> u64 {
        self.lines.last().map_or(0, |l| l.end_ms)
    }

    pub fn duration(&self) -> u64 {
        self.source
            .as_ref()
            .map_or_else(|| self.last_end(), |s| s.duration_ms)
    }

    pub fn attach(&mut self, source: Source) -> Result<()> {
        ensure!(
            source.duration_ms >= self.last_end(),
            "Video ends at {}, before the last cue at {}. Select matching media.",
            clock(source.duration_ms),
            clock(self.last_end())
        );
        if let Some(expected) = &self.source {
            ensure!(
                expected == &source,
                "This project expects {} ({} bytes, {}). Select the original file.",
                expected.file_name,
                expected.bytes,
                clock(expected.duration_ms)
            );
        }
        self.source = Some(source);
        Ok(())
    }

    pub fn timeline(&self) -> Timeline {
        let mut timeline = Timeline::default();
        let p = self.pauses;
        let mut previous_end = 0;
        for (i, line) in self.lines.iter().enumerate() {
            let gap = line.start_ms - previous_end;
            if i != 0 && p.enabled && !line.preserve_gap && gap >= p.threshold_ms {
                let before = p.retain_ms / 2;
                timeline.push(Action::Keep, previous_end + before);
                timeline.push(Action::Pause, line.start_ms - (p.retain_ms - before));
                timeline.pause_count += 1;
            }
            timeline.push(Action::Keep, line.start_ms);
            timeline.starts.push(timeline.duration);
            if line.removed {
                timeline.push(Action::Cut, line.end_ms);
                timeline.cut_count += 1;
            } else {
                timeline.push(Action::Keep, line.end_ms);
            }
            previous_end = line.end_ms;
        }
        timeline.push(Action::Keep, self.duration());
        timeline
    }

    pub fn at(&self, source: u64) -> Option<&Line> {
        let i = self.lines.partition_point(|l| l.end_ms <= source);
        self.lines
            .get(i)
            .filter(|l| l.start_ms <= source && !l.removed)
    }

    pub fn captions(&self, vtt: bool) -> String {
        let time = |ms| {
            if vtt {
                clock(ms)
            } else {
                clock(ms).replace('.', ",")
            }
        };
        let mut text = if vtt {
            "WEBVTT\n\n".to_owned()
        } else {
            String::new()
        };
        let mut number = 0;
        for (line, start) in self.lines.iter().zip(self.timeline().starts) {
            if line.removed {
                continue;
            }
            if !vtt {
                number += 1;
                writeln!(text, "{number}").unwrap();
            }
            let end = start + line.end_ms - line.start_ms;
            let escaped = line
                .text
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            writeln!(text, "{} --> {}\n{escaped}\n", time(start), time(end)).unwrap();
        }
        text
    }
}

#[derive(PartialEq, Eq)]
pub struct PartEdit {
    pub text: String,
    pub removed: bool,
    pub preserve_gap: bool,
}

impl From<&Line> for PartEdit {
    fn from(line: &Line) -> Self {
        Self {
            text: line.text.clone(),
            removed: line.removed,
            preserve_gap: line.preserve_gap,
        }
    }
}

pub enum Change {
    Removal(Vec<(usize, bool)>),
    Part(usize, PartEdit),
    Pauses(Pauses),
}

impl Change {
    fn swap(&mut self, doc: &mut Document) {
        match self {
            Self::Removal(parts) => {
                for (i, removed) in parts {
                    std::mem::swap(removed, &mut doc.lines[*i].removed);
                }
            }
            Self::Part(i, draft) => {
                let line = &mut doc.lines[*i];
                std::mem::swap(&mut draft.text, &mut line.text);
                std::mem::swap(&mut draft.removed, &mut line.removed);
                std::mem::swap(&mut draft.preserve_gap, &mut line.preserve_gap);
            }
            Self::Pauses(p) => std::mem::swap(p, &mut doc.pauses),
        }
    }
}

pub struct Editor {
    pub doc: Document,
    pub time: Timeline,
    pub dirty: bool,
    pub undo: VecDeque<Change>,
    pub redo: Vec<Change>,
}

impl Editor {
    pub fn new(doc: Document) -> Self {
        Self {
            time: doc.timeline(),
            doc,
            dirty: false,
            undo: VecDeque::new(),
            redo: Vec::new(),
        }
    }

    pub fn toggle(&mut self, i: usize, sentence: bool) {
        let part = &self.doc.lines[i];
        let updates = self
            .doc
            .lines
            .iter()
            .enumerate()
            .filter(|(j, l)| *j == i || (sentence && part.sentence == l.sentence))
            .map(|(j, _)| (j, !part.removed))
            .collect();
        self.edit(Change::Removal(updates));
    }

    fn apply(&mut self, change: &mut Change) {
        change.swap(&mut self.doc);
        self.time = self.doc.timeline();
        self.dirty = true;
    }

    pub fn edit(&mut self, mut change: Change) {
        self.apply(&mut change);
        self.redo.clear();
        if self.undo.len() == 100 {
            self.undo.pop_front();
        }
        self.undo.push_back(change);
    }

    pub fn history(&mut self, redo: bool) {
        if redo {
            if let Some(mut c) = self.redo.pop() {
                self.apply(&mut c);
                self.undo.push_back(c);
            }
        } else if let Some(mut c) = self.undo.pop_back() {
            self.apply(&mut c);
            self.redo.push(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn example() -> Editor {
        let mut doc = Document::import(include_str!(r"fixtures\scene.srt")).unwrap();
        doc.attach(Source {
            file_name: "colors.mp4".into(),
            bytes: 1234,
            duration_ms: 5000,
        })
        .unwrap();
        Editor::new(doc)
    }

    #[test]
    fn cuts_and_pauses_preserve_tails_map_boundaries_and_retime_captions() {
        let mut e = example();
        e.toggle(1, true);
        e.edit(Change::Pauses(Pauses {
            enabled: true,
            ..Pauses::default()
        }));
        assert_eq!(e.time.duration, 2800);
        assert_eq!(e.time.source_at(999), Some(999));
        assert_eq!(e.time.source_at(1000), Some(2000));
        assert_eq!(e.time.source_at(1150), Some(3350));
        assert_eq!(e.time.source_at(2799), Some(4999));
        assert_eq!(e.time.source_at(2800), None);
        for vtt in [false, true] {
            let captions = transcript::parse(&e.doc.captions(vtt)).unwrap();
            assert_eq!(captions.len(), 2);
            assert_eq!((captions[1].start_ms, captions[1].end_ms), (1300, 2550));
        }
        e.history(false);
        assert_eq!(e.time.duration, 4000);
        e.history(false);
        assert_eq!(e.time, example().time);
        e.history(true);
        assert_eq!(e.time.cut_count, 1);
    }

    #[test]
    fn keeping_one_gap_is_saved_and_undo_restores_the_pace() {
        let mut e = example();
        e.edit(Change::Pauses(Pauses {
            enabled: true,
            ..Default::default()
        }));
        let shortened = e.time.clone();
        let mut draft = PartEdit::from(&e.doc.lines[2]);
        draft.preserve_gap = true;
        e.edit(Change::Part(2, draft));
        assert_eq!(e.time.duration, 5000);
        let saved = String::from_utf8(e.doc.encode().unwrap()).unwrap();
        assert_eq!(Document::reopen(&saved).unwrap().timeline(), e.time);
        e.history(false);
        assert_eq!(e.time, shortened);
    }

    #[test]
    fn whole_sentence_and_partial_restoration_are_independently_reversible() {
        let mut e = Editor::new(
            Document::import(
                "00:00.000 --> 00:01.000\nSplit\n\n00:01.000 --> 00:02.000\nsentence.",
            )
            .unwrap(),
        );
        e.toggle(1, true);
        assert_eq!(e.time.duration, 0);
        e.toggle(0, false);
        assert_eq!(e.time.duration, 1000);
        e.toggle(1, true);
        assert_eq!(e.time.duration, 2000);
        e.history(false);
        assert_eq!(e.time.starts, [0, 1000]);
        assert!(e.doc.lines[1].removed);
        let mut draft = PartEdit::from(&e.doc.lines[0]);
        draft.text = "New & <safe>".into();
        e.edit(Change::Part(0, draft));
        assert!(e.redo.is_empty());
        assert_eq!(
            transcript::parse(&e.doc.captions(true)).unwrap()[0].text,
            "New & <safe>"
        );
    }

    #[test]
    fn project_round_trip_restores_removed_sentences_and_rejects_invalid_edits() {
        let mut e = example();
        let mut draft = PartEdit::from(&e.doc.lines[1]);
        draft.text = "Correction.".into();
        e.edit(Change::Part(1, draft));
        e.toggle(1, true);
        let json = String::from_utf8(e.doc.encode().unwrap()).unwrap();
        let mut loaded = Editor::new(Document::reopen(&json).unwrap());
        assert_eq!(e.time, loaded.time);
        loaded.toggle(1, true);
        assert!(loaded.doc.captions(false).contains("Correction."));
        assert_eq!(loaded.doc.lines[1].original, "Remove this green shot!");
        for invalid in [
            json.replace("\"end_ms\": 2000", "\"end_ms\": 0"),
            json.replace("\"version\": 1", "\"version\": 7"),
            json.replace("colors.mp4", "..\\\\missing.mp4"),
        ] {
            assert!(Document::reopen(&invalid).is_err());
        }
        assert!(
            e.doc
                .attach(Source {
                    file_name: "other.mp4".into(),
                    bytes: 1234,
                    duration_ms: 5000
                })
                .is_err()
        );
    }
}
