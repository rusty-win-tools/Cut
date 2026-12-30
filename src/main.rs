#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod viewer;
mod workspace;

use anyhow::Result;
use cut::{
    edit::{Change, PartEdit, Pauses},
    files::{CAPTIONS, MOVIES, Save},
    media::{Movie, Render},
    transcript::{MAX_TEXT, clock, valid_text},
};
use pulse_ui::{self as pulse, Shell, eframe, egui::*};
use rfd::FileDialog;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering, mpsc::TryRecvError},
    time::Duration,
};
use viewer::Viewer;
use workspace::{Done, Inputs, Job, Workspace};

fn main() {
    pulse::run("Cut", |_, shell| Cut::new(shell));
}

const TRANSCRIPT: usize = 0;
const PREVIEW: usize = 1;
const MAP: usize = 2;
const EXPORT: usize = 3;

enum Action {
    Open(Inputs),
    Clear,
    Close,
    Save(Save),
    Render(PathBuf),
}

enum Prompt {
    Discard(Action),
    Edit(usize, PartEdit),
    Pauses(Pauses),
    Export(PathBuf),
}

struct Cut {
    shell: Shell,
    page: usize,
    work: Option<Workspace>,
    movie: Option<Movie>,
    viewer: Viewer,
    job: Option<Job>,
    prompt: Option<Prompt>,
    error: Option<String>,
    saved: Option<PathBuf>,
    quitting: bool,
}

impl Cut {
    fn new(shell: Shell) -> Self {
        Self {
            shell,
            page: TRANSCRIPT,
            work: None,
            movie: None,
            viewer: Viewer::default(),
            job: None,
            prompt: None,
            error: None,
            saved: None,
            quitting: false,
        }
    }

    fn dirty(&self) -> bool {
        self.work.as_ref().is_some_and(|w| w.editor.dirty)
    }

    fn start(&mut self, ctx: &Context, action: Action) -> Result<()> {
        self.error = None;
        self.viewer.close();
        match action {
            Action::Open(inputs) => {
                let current = self.movie.clone().filter(|_| self.work.is_none());
                self.job = Some(Job::start(ctx, "Opening files", None, move || {
                    inputs.load(current)
                })?);
            }
            Action::Save(save) => {
                let Some(work) = &self.work else {
                    return Ok(());
                };
                let path = FileDialog::new()
                    .set_title("Choose an unused file name")
                    .add_filter(save.ext(), &[save.ext()])
                    .set_file_name(save.file())
                    .save_file();
                if let Some(mut path) = path {
                    if path.extension().is_none() {
                        path.set_extension(save.ext());
                    }
                    let doc = work.editor.doc.clone();
                    self.job = Some(Job::start(ctx, "Saving a new copy", None, move || {
                        save.write(&path, &doc)?;
                        Ok(Done::Saved(save, path))
                    })?);
                }
            }
            Action::Render(parent) => {
                if let (Some(movie), Some(work)) = (&self.movie, &self.work) {
                    let movie = movie.clone();
                    let doc = work.editor.doc.clone();
                    let render = Arc::new(Render::default());
                    self.job = Some(Job::start(
                        ctx,
                        "Rendering MP4",
                        Some(render.clone()),
                        move || movie.export(&doc, &parent, &render).map(Done::Rendered),
                    )?);
                }
            }
            Action::Clear => {
                self.work = None;
                self.movie = None;
                self.saved = None;
                self.viewer = Viewer::default();
                self.page = TRANSCRIPT;
            }
            Action::Close => {
                self.quitting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        Ok(())
    }

    fn request(&mut self, ctx: &Context, action: Action) {
        if self.job.is_some() || self.prompt.is_some() {
            return;
        }
        let discard = match &action {
            Action::Open(inputs) => inputs.replaces_transcript(),
            Action::Clear | Action::Close => true,
            _ => false,
        };
        if self.dirty() && discard {
            self.viewer.close();
            self.prompt = Some(Prompt::Discard(action));
        } else if let Err(e) = self.start(ctx, action) {
            self.error = Some(format!("{e:#}"));
        }
    }

    fn open(&mut self, ctx: &Context, paths: Vec<PathBuf>) {
        match Inputs::from_paths(paths) {
            Ok(input) => self.request(ctx, Action::Open(input)),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn choose(&mut self, ctx: &Context, video: bool) {
        self.viewer.close();
        let (label, extensions) = if video {
            ("Video", MOVIES)
        } else {
            ("Transcript or Cut project", CAPTIONS)
        };
        if let Some(path) = FileDialog::new()
            .set_title(label)
            .add_filter(label, extensions)
            .pick_file()
        {
            self.open(ctx, vec![path]);
        }
    }

    fn complete(&mut self, done: Done) -> Result<()> {
        match done {
            Done::Open(work, movie) => {
                self.work = Some(*work);
                self.movie = movie;
                self.page = TRANSCRIPT;
                self.viewer = Viewer::default();
                self.saved = None;
            }
            Done::Movie(movie) => {
                if let Some(w) = &mut self.work {
                    let first = w.editor.doc.source.is_none();
                    w.editor.doc.attach(movie.source.clone())?;
                    w.editor.time = w.editor.doc.timeline();
                    w.editor.dirty |= first;
                }
                self.movie = Some(movie);
                self.viewer = Viewer::default();
            }
            Done::Saved(save, path) => {
                if save == Save::Project
                    && let Some(work) = &mut self.work
                {
                    work.editor.dirty = false;
                }
                self.shell.notice(format!("Saved {}", path.display()));
                self.saved = Some(path);
            }
            Done::Rendered(dir) => {
                if let Some(work) = &mut self.work {
                    work.editor.dirty = false;
                }
                self.shell.notice(
                    "Render complete. The new folder also contains the project and captions.",
                );
                self.saved = Some(dir);
                self.page = EXPORT;
            }
        }
        Ok(())
    }

    fn poll(&mut self, ctx: &Context) {
        if let Some(job) = &self.job {
            let result = match job.result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    Err(anyhow::anyhow!("The worker stopped unexpectedly"))
                }
            };
            self.job = None;
            if let Err(error) = result.and_then(|done| self.complete(done)) {
                self.error = Some(format!("{error:#}"));
            }
        }
    }

    fn history(&mut self, redo: bool) {
        if let Some(w) = &mut self.work {
            w.editor.history(redo);
            w.filter();
            self.viewer.close();
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        if ctx.input(|i| i.viewport().close_requested())
            && !self.quitting
            && (self.dirty() || self.job.is_some() || self.prompt.is_some())
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if self.job.is_some() {
                self.shell
                    .notice("Let the current task finish or cancel the render before closing.");
            } else {
                self.request(ctx, Action::Close);
            }
        }
        if self.job.is_some() || self.prompt.is_some() {
            return;
        }
        let dropped = pulse::dropped(ctx);
        if !dropped.is_empty() {
            self.open(ctx, dropped);
            return;
        }
        let ctrl = |key| ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, key));
        if ctrl(Key::O) {
            self.choose(ctx, false);
        } else if ctrl(Key::M) {
            self.choose(ctx, true);
        } else if ctrl(Key::S) {
            self.request(ctx, Action::Save(Save::Project));
        } else if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::F)) {
            self.page = TRANSCRIPT;
        } else if !ctx.wants_keyboard_input() {
            if ctrl(Key::Z) {
                self.history(false);
            }
            if ctrl(Key::Y) {
                self.history(true);
            }
        }
    }

    fn job_bar(&self, ui: &mut Ui) {
        if let Some(job) = &self.job {
            let t = self.shell.t;
            pulse::panel(ui, t, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(job.message);
                    if let Some(render) = &job.render {
                        let canceled = render.cancel.load(Ordering::Relaxed);
                        if canceled {
                            ui.label("Canceling…");
                        } else if ui.button("Cancel render").clicked() {
                            render.cancel.store(true, Ordering::Relaxed);
                        }
                    }
                });
                if let Some(render) = &job.render {
                    pulse::meter(
                        ui,
                        t,
                        render.percent.load(Ordering::Relaxed) as f32 / 100.,
                        t.accent,
                    );
                }
            });
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let ctx = ui.ctx().clone();
        let title = ["Transcript", "Preview", "Source map", "Export"][self.page];
        pulse::header(ui, title, |ui| {
            if self.work.is_some()
                && ui
                    .button("Save edits")
                    .on_hover_text("New .cut.json file  •  Ctrl+S")
                    .clicked()
            {
                self.request(&ctx, Action::Save(Save::Project));
            }
            if ui
                .button("Video…")
                .on_hover_text("Attach the source video  •  Ctrl+M")
                .clicked()
            {
                self.choose(&ctx, true);
            }
            if pulse::primary(ui, t, "Open…")
                .on_hover_text("SRT, WebVTT or Cut project  •  Ctrl+O")
                .clicked()
            {
                self.choose(&ctx, false);
            }
            if (self.work.is_some() || self.movie.is_some()) && ui.button("New").clicked() {
                self.request(&ctx, Action::Clear);
            }
        });
        if let Some(w) = &self.work {
            let name = if self.dirty() {
                format!("{}  •  unsaved", w.title)
            } else {
                w.title.clone()
            };
            let video = if let Some(m) = &self.movie {
                format!("{}  •  {} × {}", m.source.file_name, m.width, m.height)
            } else if let Some(source) = &w.editor.doc.source {
                format!("Reconnect {} via Video…", source.file_name)
            } else {
                "No video attached • using last cue end".into()
            };
            ui.add(Label::new(pulse::small(t, format!("{name}    /    {video}"))).truncate())
                .on_hover_text(format!("{name}\n{video}"));
        }
    }

    fn empty(&self, ui: &mut Ui) {
        let t = self.shell.t;
        if let Some(movie) = &self.movie {
            pulse::panel(ui, t, |ui| {
                ui.label(pulse::section("Video ready"));
                ui.add(Label::new(&movie.source.file_name).wrap());
                ui.label(pulse::small(t, clock(movie.source.duration_ms)));
            });
        }
        pulse::empty(
            ui,
            t,
            "\u{e8c6}",
            "Open the words you want to edit",
            "Drop an SRT or WebVTT transcript and a local video here, or open a .cut.json project. You can edit captions before attaching footage.",
        );
        pulse::panel(ui, t, |ui| {
            ui.label(pulse::section("From transcript to a new MP4"));
            ui.label("1   Find a line. Cut or restore a sentence, or select its text to correct the caption.");
            ui.label("2   Review joins in Preview and check exact timings in Source map.");
            ui.label("3   Export the video, retimed captions and a reversible edit list together.");
            ui.label(pulse::small(
                t,
                "Windows media codecs • local files only • originals are never changed",
            ));
        });
    }

    fn transcript(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let w = self.work.as_mut().unwrap();
        let time = &w.editor.time;
        let mut undo = None;
        ui.horizontal_wrapped(|ui| {
            pulse::badge(
                ui,
                t,
                &format!(
                    "{} → {}",
                    clock(w.editor.doc.duration()),
                    clock(time.duration)
                ),
            );
            ui.label(pulse::small(
                t,
                format!("{} cut  •  {} gaps", time.cut_count, time.pause_count),
            ));
            if ui.button("Pause edits").clicked() {
                self.prompt = Some(Prompt::Pauses(w.editor.doc.pauses));
            }
            if ui
                .add_enabled(!w.editor.undo.is_empty(), Button::new("Undo"))
                .on_hover_text("Ctrl+Z")
                .clicked()
            {
                undo = Some(false);
            }
            if ui
                .add_enabled(!w.editor.redo.is_empty(), Button::new("Redo"))
                .on_hover_text("Ctrl+Y")
                .clicked()
            {
                undo = Some(true);
            }
        });
        let mut changed = false;
        ui.horizontal(|ui| {
            changed |= ui.checkbox(&mut w.removed_only, "Cut only").changed();
            let before = w.query.clone();
            pulse::search(
                ui,
                &mut w.query,
                "Find original or edited wording  •  Ctrl+F",
                ui.available_width() - 148.,
            );
            if pulse::glyph_button(ui, "\u{e711}", "Clear search").clicked() {
                w.query.clear();
            }
            changed |= before != w.query;
            pulse::badge(ui, t, &format!("{} parts", w.rows.len()));
        });
        if changed {
            w.filter();
        }
        if let Some(redo) = undo {
            w.editor.history(redo);
            w.filter();
        }
        let time = &w.editor.time;
        ui.label(pulse::small(t, "Select text to edit. Cut affects the full sentence (S#). ~ marks estimated boundaries."));
        if w.rows.is_empty() {
            pulse::empty(
                ui,
                t,
                "\u{e721}",
                "No matching parts",
                "Clear the search or turn off Cut only.",
            );
            return;
        }
        let mut toggle = None;
        let mut list = ScrollArea::vertical().id_salt("transcript-list");
        if changed {
            list = list.vertical_scroll_offset(0.);
        }
        list.show_rows(ui, 62., w.rows.len(), |ui, rows| {
            for row in rows {
                let i = w.rows[row];
                let part = &w.editor.doc.lines[i];
                let marker = if part.estimated { "~" } else { "" };
                let output = if part.removed {
                    "Cut".into()
                } else {
                    clock(time.starts[i])
                };
                let protected = if part.preserve_gap {
                    "   •   Gap kept"
                } else {
                    ""
                };
                let label = format!(
                    "S{}   •   {marker}{} – {}    →    {output}{protected}",
                    part.sentence,
                    clock(part.start_ms),
                    clock(part.end_ms)
                );
                ui.horizontal(|ui| {
                    let (verb, color) = if part.removed {
                        ("Restore", t.accent)
                    } else {
                        ("Cut", t.danger)
                    };
                    if ui
                        .add_sized(
                            [86., pulse::ROW],
                            Button::new(RichText::new(verb).color(color)),
                        )
                        .on_hover_text(format!("{verb} sentence {}", part.sentence))
                        .clicked()
                    {
                        toggle = Some(i);
                    }
                    let width = ui.available_width() - pulse::CONTROL - 10.;
                    ui.allocate_ui_with_layout(
                        vec2(width, 62.),
                        Layout::top_down(Align::Min),
                        |ui| {
                            let text = if part.removed {
                                format!("Cut   /   {}", part.text)
                            } else {
                                part.text.clone()
                            };
                            if pulse::item(ui, t, &text, &label, part.removed)
                                .on_hover_text(&part.text)
                                .clicked()
                            {
                                self.prompt = Some(Prompt::Edit(i, PartEdit::from(part)));
                            }
                        },
                    );
                    if pulse::glyph_button(ui, "\u{e768}", "Inspect in Preview").clicked() {
                        self.viewer.cursor = time.starts[i];
                        self.page = PREVIEW;
                    }
                });
            }
        });
        if let Some(i) = toggle {
            w.editor.toggle(i, true);
            w.filter();
        }
    }

    fn export(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let editor = &self.work.as_ref().unwrap().editor;
        let time = &editor.time;
        let mut save = None;
        pulse::panel(ui, t, |ui| {
            ui.label(pulse::section("Render a new video"));
            pulse::property(
                ui,
                t,
                "Edited length",
                &format!("{}  •  {} clips", clock(time.duration), time.kept().count()),
            );
            pulse::property(
                ui,
                t,
                "Removed",
                &format!(
                    "{}  •  {} parts, {} gaps",
                    clock(editor.doc.duration() - time.duration),
                    time.cut_count,
                    time.pause_count
                ),
            );
            if let Some(movie) = &self.movie {
                let (w, h) = movie.size(1920);
                pulse::property(ui, t, "Output", &format!("{w} × {h}  •  H.264 MP4"));
            } else {
                ui.colored_label(
                    t.warning,
                    "Attach the matching local video via Video… before rendering.",
                );
            }
            if time.duration == 0 {
                ui.colored_label(t.warning, "Restore a sentence to leave some footage.");
            }
            if time.kept().count() > 512 {
                ui.colored_label(
                    t.warning,
                    "Rendering supports up to 512 kept clips. Use fewer cuts.",
                );
            }
            ui.label(pulse::small(t, "Includes both caption formats and the edit list. The edit list contains removed text. No overwrites."));
            ui.horizontal_wrapped(|ui| {
                let ready = self.movie.is_some() && time.duration > 0 && time.kept().count() <= 512;
                if ui
                    .add_enabled_ui(ready, |ui| pulse::primary(ui, t, "Choose export folder…"))
                    .inner
                    .clicked()
                    && let Some(parent) = FileDialog::new()
                        .set_title("Create a new Cut export inside…")
                        .pick_folder()
                {
                    self.prompt = Some(Prompt::Export(parent));
                }
                if ui.button("Preview edit").clicked() {
                    self.page = PREVIEW;
                }
            });
        });
        pulse::panel(ui, t, |ui| {
            ui.label(pulse::section("Save separately"));
            ui.label(pulse::small(t, "Reopen the JSON to restore cuts or wording. Caption files contain only the kept lines."));
            ui.horizontal_wrapped(|ui| {
                if ui.button("Save edit list…").clicked() {
                    save = Some(Save::Project);
                }
                let kept = time.cut_count != editor.doc.lines.len();
                if ui.add_enabled(kept, Button::new("Retimed SRT…")).clicked() {
                    save = Some(Save::Srt);
                }
                if ui.add_enabled(kept, Button::new("Retimed VTT…")).clicked() {
                    save = Some(Save::Vtt);
                }
            });
        });
        if let Some(path) = &self.saved {
            pulse::panel(ui, t, |ui| {
                ui.label("Last saved");
                ui.add(
                    Label::new(path.display().to_string())
                        .wrap()
                        .selectable(true),
                );
                if ui.button("Show in Explorer").clicked()
                    && let Err(e) = pulse::native::reveal(path)
                {
                    self.error = Some(e.to_string());
                }
            });
        }
        if let Some(save) = save {
            self.request(ui.ctx(), Action::Save(save));
        }
    }

    fn modal(&mut self, ctx: &Context) {
        let Some(mut prompt) = self.prompt.take() else {
            return;
        };
        let t = self.shell.t;
        let mut confirm = false;
        let close = match &mut prompt {
            Prompt::Discard(_) => pulse::dialog(ctx, t, "Discard unsaved edits?", |ui| {
                ui.label("Cancel and use Save edits to keep a reversible copy. Your original files will not change.");
                ui.horizontal(|ui| {
                    confirm = ui.button("Discard edits").clicked();
                    pulse::primary(ui, t, "Cancel").clicked() || confirm
                })
                .inner
            }),
            Prompt::Export(parent) => {
                pulse::dialog(ctx, t, "Render a new folder?", |ui| {
                    ui.label("Create a numbered Cut export folder here:");
                    ui.add(Label::new(parent.display().to_string()).wrap());
                    ui.label("video.mp4  •  video.srt  •  video.vtt  •  edits.cut.json");
                    ui.label(pulse::small(t, "Removed text stays in the JSON only. Keep it private if sharing your video."));
                    ui.horizontal(|ui| {
                        confirm = pulse::primary(ui, t, "Render").clicked();
                        ui.button("Cancel").clicked() || confirm
                    })
                    .inner
                })
            }
            Prompt::Pauses(pauses) => pulse::dialog(ctx, t, "Shorten long gaps", |ui| {
                ui.label("Uses gaps between original captions, not audio detection. A gap can still contain speech or music.");
                ui.checkbox(&mut pauses.enabled, "Shorten gaps");
                ui.add_enabled_ui(pauses.enabled, |ui| {
                    ui.add(
                        Slider::new(&mut pauses.threshold_ms, 500..=30_000)
                            .suffix(" ms")
                            .text("At least"),
                    );
                    pauses.retain_ms = pauses.retain_ms.min(pauses.threshold_ms - 1);
                    ui.add(
                        Slider::new(&mut pauses.retain_ms, 0..=pauses.threshold_ms - 1)
                            .suffix(" ms")
                            .text("Keep"),
                    );
                });
                ui.label(pulse::small(t, "Retained time is split between the two edges. The opening and ending stay intact."));
                ui.horizontal(|ui| {
                    confirm = pulse::primary(ui, t, "Apply").clicked();
                    ui.button("Cancel").clicked() || confirm
                })
                .inner
            }),
            Prompt::Edit(i, draft) => {
                let lines = &self.work.as_ref().unwrap().editor.doc.lines;
                let part = &lines[*i];
                let gap = if *i == 0 {
                    0
                } else {
                    part.start_ms - lines[*i - 1].end_ms
                };
                pulse::dialog(
                    ctx,
                    t,
                    &format!("Sentence {}   /   cue {}", part.sentence, part.cue),
                    |ui| {
                        ui.label(pulse::small(
                            t,
                            format!("Source  {} – {}", clock(part.start_ms), clock(part.end_ms)),
                        ));
                        if part.estimated {
                            ui.colored_label(t.warning, "The source cue contains several sentences. This split is estimated.");
                        }
                        ScrollArea::vertical()
                            .max_height(52.)
                            .show(ui, |ui| ui.label(format!("Original: {}", part.original)));
                        ui.label("Caption correction • does not change speech");
                        ScrollArea::vertical()
                            .id_salt("edit-words")
                            .max_height(80.)
                            .show(ui, |ui| {
                                ui.add(
                                    TextEdit::multiline(&mut draft.text)
                                        .id_salt(("caption", *i))
                                        .char_limit(MAX_TEXT)
                                        .desired_rows(3)
                                        .desired_width(f32::INFINITY),
                                );
                            });
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Use original").clicked() {
                                draft.text.clone_from(&part.original);
                            }
                            ui.checkbox(&mut draft.removed, "Cut this part");
                        });
                        if gap >= 500 {
                            ui.checkbox(
                                &mut draft.preserve_gap,
                                format!("Keep preceding {gap} ms gap even with pause edits"),
                            );
                        }
                        let cut_empty = draft.removed && draft.text.trim().is_empty();
                        let valid = cut_empty || valid_text(draft.text.trim());
                        if !valid {
                            ui.colored_label(
                                t.warning,
                                "Use one non-empty line. To remove it, tick Cut this part.",
                            );
                        }
                        ui.horizontal(|ui| {
                            confirm = ui
                                .add_enabled_ui(valid, |ui| pulse::primary(ui, t, "Apply part"))
                                .inner
                                .clicked();
                            if confirm && cut_empty {
                                draft.text.clone_from(&part.text);
                            }
                            ui.button("Cancel").clicked() || confirm
                        })
                        .inner
                    },
                )
            }
        };
        if !close {
            self.prompt = Some(prompt);
            return;
        }
        if !confirm {
            return;
        }
        match prompt {
            Prompt::Discard(action) => {
                if let Err(e) = self.start(ctx, action) {
                    self.error = Some(format!("{e:#}"));
                }
            }
            Prompt::Export(path) => self.request(ctx, Action::Render(path)),
            Prompt::Pauses(pauses) => {
                if let Some(w) = &mut self.work
                    && pauses != w.editor.doc.pauses
                {
                    w.editor.edit(Change::Pauses(pauses));
                }
            }
            Prompt::Edit(i, mut draft) => {
                draft.text = draft.text.trim().into();
                if let Some(w) = &mut self.work
                    && draft != PartEdit::from(&w.editor.doc.lines[i])
                {
                    w.editor.edit(Change::Part(i, draft));
                    w.filter();
                }
            }
        }
    }
}

impl eframe::App for Cut {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        self.shortcuts(ctx);
        self.shell.nav(
            ctx,
            &mut self.page,
            &[
                ("\u{e8a5}", "Transcript"),
                ("\u{e768}", "Preview"),
                ("\u{e943}", "Source map"),
                ("\u{e74e}", "Export"),
            ],
            "Ctrl+O   Open\nCtrl+M   Video\nCtrl+S   Save edits",
        );
        if self.page != PREVIEW {
            self.viewer.close();
        }
        let t = self.shell.t;
        pulse::body(t).show(ctx, |ui| {
            self.job_bar(ui);
            if let Some(message) = &self.error {
                let mut dismiss = false;
                ui.horizontal(|ui| {
                    dismiss = ui.small_button("Dismiss").clicked();
                    ui.add(Label::new(RichText::new(message).color(t.danger)).wrap());
                });
                if dismiss {
                    self.error = None;
                }
            }
            ui.add_enabled_ui(self.job.is_none(), |ui| {
                self.header(ui);
                if self.work.is_none() {
                    ScrollArea::vertical().show(ui, |ui| self.empty(ui));
                } else if self.page == TRANSCRIPT {
                    self.transcript(ui);
                } else if self.page == MAP {
                    if let Some(cursor) =
                        viewer::source_map(ui, t, &self.work.as_ref().unwrap().editor)
                    {
                        self.viewer.cursor = cursor;
                        self.page = PREVIEW;
                    }
                } else {
                    ScrollArea::vertical().id_salt(self.page).show(ui, |ui| {
                        if self.page == EXPORT {
                            self.export(ui);
                        } else if self.job.is_none() && self.prompt.is_none() {
                            self.viewer.show(
                                ui,
                                t,
                                &self.work.as_ref().unwrap().editor,
                                self.movie.as_ref(),
                            );
                        }
                    });
                }
            });
        });
        self.modal(ctx);
        self.shell.finish(ctx);
    }
}
