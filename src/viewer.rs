use cut::{
    edit::{Action, Editor},
    media::Movie,
    preview::Preview,
    transcript::clock,
};
use pulse_ui::{self as pulse, Palette, egui::*};

#[derive(Default)]
pub struct Viewer {
    pub cursor: u64,
    decoder: Option<Preview>,
    texture: Option<TextureHandle>,
    error: Option<String>,
    playing: bool,
    waiting: bool,
}

impl Viewer {
    pub fn close(&mut self) {
        *self = Self {
            cursor: self.cursor,
            ..Self::default()
        };
    }

    fn request(&mut self, play: bool) {
        self.error = None;
        self.playing = play;
        if let Some(player) = &self.decoder {
            match player.seek(self.cursor, play) {
                Ok(()) => self.waiting = true,
                Err(e) => self.fail(e),
            }
        }
    }

    fn fail(&mut self, err: anyhow::Error) {
        self.error = Some(format!("{err:#}"));
        self.playing = false;
        self.waiting = false;
    }

    fn poll(&mut self, ctx: &Context, editor: &Editor, movie: Option<&Movie>) {
        if self.decoder.is_none()
            && self.error.is_none()
            && let Some(movie) = movie
        {
            match Preview::new(ctx, movie.clone(), editor.time.clone()) {
                Ok(preview) => {
                    self.decoder = Some(preview);
                    self.request(false);
                }
                Err(e) => self.fail(e),
            }
        }
        match self.decoder.as_ref().and_then(Preview::take) {
            Some(Ok(frame)) => {
                self.cursor = frame.position.min(editor.time.duration.saturating_sub(1));
                self.waiting = false;
                self.playing = frame.playing;
                if let Some(texture) = &mut self.texture {
                    texture.set(frame.image, TextureOptions::LINEAR);
                } else {
                    self.texture =
                        Some(ctx.load_texture("Edited frame", frame.image, TextureOptions::LINEAR));
                }
            }
            Some(Err(e)) => self.fail(e),
            None => (),
        }
    }

    pub fn show(&mut self, ui: &mut Ui, t: Palette, editor: &Editor, movie: Option<&Movie>) {
        let time = &editor.time;
        if time.duration == 0 {
            pulse::empty(
                ui,
                t,
                "\u{e714}",
                "No footage left",
                "Restore a sentence in Transcript.",
            );
            return;
        }
        self.cursor = self.cursor.min(time.duration - 1);
        self.poll(ui.ctx(), editor, movie);
        let source = time.source_at(self.cursor).unwrap_or_default();
        let height = (ui.available_height() - 225.).clamp(135., 410.);
        let caption = editor
            .doc
            .at(source)
            .map_or("No caption", |line| line.text.as_str());
        pulse::panel(ui, t, |ui| {
            if movie.is_some() {
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
                ui.painter()
                    .rect_filled(rect, pulse::RADIUS, Color32::BLACK);
                if let Some(tex) = &self.texture {
                    let size = tex.size_vec2();
                    let scale = (rect.width() / size.x).min(rect.height() / size.y);
                    ui.painter().image(
                        tex.id(),
                        Rect::from_center_size(rect.center(), size * scale),
                        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                        Color32::WHITE,
                    );
                }
                if self.waiting {
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "Decoding…",
                        pulse::bold(16.),
                        Color32::WHITE,
                    );
                }
            } else {
                ui.label(pulse::small(
                    t,
                    "Caption preview only. Attach your video to play the edited footage.",
                ));
            }
            ui.vertical_centered(|ui| ui.label(pulse::section(caption)));
            ui.horizontal_wrapped(|ui| {
                pulse::badge(
                    ui,
                    t,
                    &format!("Edit  {} / {}", clock(self.cursor), clock(time.duration)),
                );
                ui.label(pulse::small(t, format!("Source  {}", clock(source))));
            });
            ui.spacing_mut().slider_width = ui.available_width();
            if ui
                .add(
                    Slider::new(&mut self.cursor, 0..=time.duration - 1)
                        .show_value(false)
                        .text(""),
                )
                .changed()
            {
                self.request(false);
            }
            ui.horizontal_wrapped(|ui| {
                let toggle = ui
                    .add_enabled_ui(movie.is_some(), |ui| {
                        pulse::primary(ui, t, if self.playing { "Pause" } else { "Play edit" })
                            .on_hover_text("Space • Windows audio and video")
                            .clicked()
                    })
                    .inner;
                let space = !ui.ctx().wants_keyboard_input()
                    && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space));
                if movie.is_some() && (toggle || space) {
                    if !self.playing && self.cursor + 100 >= time.duration {
                        self.cursor = 0;
                    }
                    self.request(!self.playing);
                }
                if ui.button("Start").clicked() {
                    self.cursor = 0;
                    self.request(false);
                }
                let joins = || {
                    time.spans
                        .iter()
                        .filter(|s| s.action != Action::Keep)
                        .map(|s| s.output_in_ms.min(time.duration - 1))
                };
                let previous = joins().take_while(|&p| p < self.cursor).last();
                let next = joins().find(|&p| p > self.cursor);
                for (label, position) in [("Previous join", previous), ("Next join", next)] {
                    if ui
                        .add_enabled(position.is_some(), Button::new(label))
                        .clicked()
                    {
                        self.cursor = position.unwrap();
                        self.request(false);
                    }
                }
                if self.waiting {
                    ui.spinner();
                }
            });
        });
        if let Some(error) = &self.error {
            ui.colored_label(t.warning, error);
            if ui.button("Retry preview").clicked() {
                self.close();
            }
        }
        ui.label(pulse::small(
            t,
            "The slider follows the edited video. Joins skip cut sentences and shortened gaps.",
        ));
    }
}

pub fn source_map(ui: &mut Ui, t: Palette, editor: &Editor) -> Option<u64> {
    let mut seek = None;
    let time = &editor.time;
    ui.label(pulse::small(
        t,
        "Select a range to inspect its start or join in Preview. Times are end-exclusive.",
    ));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 16.), Sense::hover());
    ui.painter().rect_filled(rect, 3, t.accent);
    let x = |at: u64| rect.left() + rect.width() * (at as f32 / editor.doc.duration() as f32);
    for span in &time.spans {
        let color = match span.action {
            Action::Keep => continue,
            Action::Cut => t.danger,
            Action::Pause => t.warning,
        };
        let start = x(span.source_in_ms);
        ui.painter().rect_filled(
            Rect::from_min_max(
                pos2(start, rect.top()),
                pos2(x(span.source_out_ms).max(start + 1.), rect.bottom()),
            ),
            0,
            color,
        );
    }
    let row = |ui: &mut Ui, label: &str, original: &str, result: &str, header| {
        pulse::row(
            ui,
            t,
            &[
                (label, 0.15, Align::Min),
                (original, 0.425, Align::Min),
                (result, 0.425, Align::Min),
            ],
            header,
            false,
        )
    };
    row(ui, "Action", "Source", "Edited timeline", true);
    ScrollArea::vertical().id_salt("source-ranges").show_rows(
        ui,
        pulse::ROW,
        time.spans.len(),
        |ui, rows| {
            for i in rows {
                let span = &time.spans[i];
                let action = match span.action {
                    Action::Keep => "Keep",
                    Action::Cut => "Cut",
                    Action::Pause => "Gap",
                };
                let source = format!(
                    "{} – {}",
                    clock(span.source_in_ms),
                    clock(span.source_out_ms)
                );
                let edited = if span.action == Action::Keep {
                    format!(
                        "{} – {}",
                        clock(span.output_in_ms),
                        clock(span.output_out_ms)
                    )
                } else {
                    format!("Join at {}", clock(span.output_in_ms))
                };
                if row(ui, action, &source, &edited, false)
                    .on_hover_text(format!("{source} → {edited}"))
                    .clicked()
                {
                    seek = Some(span.output_in_ms);
                }
            }
        },
    );
    seek
}
