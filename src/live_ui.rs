use crate::{
    live::{Session, Update},
    native,
};
use eframe::egui::{
    self, Align, Button, Color32, Frame, Layout, Margin, RichText, Stroke, TextEdit, Vec2,
};
use std::sync::mpsc::TryRecvError;

const BACK: Color32 = Color32::from_rgb(18, 27, 34);
const CARD: Color32 = Color32::from_rgb(28, 41, 49);
const EDGE: Color32 = Color32::from_rgb(55, 70, 77);
const INK: Color32 = Color32::from_rgb(237, 246, 241);
const SECONDARY: Color32 = Color32::from_rgb(176, 195, 196);
const GREEN: Color32 = Color32::from_rgb(179, 241, 201);
const RED: Color32 = Color32::from_rgb(255, 180, 173);

#[derive(Default)]
pub struct Panel {
    session: Option<Session>,
    status: String,
    input: String,
    output: String,
    action: String,
    prompt: String,
    frames: u32,
    audio: u32,
    tokens: Option<u64>,
    permissions: bool,
    stopping: bool,
    failed: bool,
}

impl Panel {
    pub fn active(&self) -> bool {
        self.session.is_some()
    }

    fn begin(&mut self, ctx: &egui::Context) {
        self.status = "Connecting…".into();
        self.input.clear();
        self.output.clear();
        self.action.clear();
        self.frames = 0;
        self.audio = 0;
        self.tokens = None;
        self.stopping = false;
        self.failed = false;
        self.session = Some(Session::start(
            crate::live::Provider::Gemini,
            crate::ui::repaint(ctx),
        ));
    }

    pub fn stop(&mut self) {
        if let Some(session) = &self.session {
            self.stopping = true;
            self.status = "Stopping the session…".into();
            session.stop();
        }
    }

    pub fn poll(&mut self) {
        let Some(session) = &self.session else { return };
        loop {
            match session.events.try_recv() {
                Ok(Update::Status(text)) if !self.stopping => self.status = text,
                Ok(Update::ResetInput) => self.input.clear(),
                Ok(Update::ResetOutput) => self.output.clear(),
                Ok(Update::Input(text)) => append(&mut self.input, &text),
                Ok(Update::Output(text)) => append(&mut self.output, &text),
                Ok(Update::Action(text, _)) => self.action = text,
                Ok(Update::Counters { audio, frames }) => {
                    self.audio = audio;
                    self.frames = frames;
                }
                Ok(Update::Tokens(tokens)) => self.tokens = Some(tokens),
                Ok(Update::End(error)) => {
                    self.failed = error.is_some() && !self.stopping;
                    self.status = if self.failed {
                        error.unwrap_or_default()
                    } else {
                        "Sharing stopped.".into()
                    };
                    self.stopping = false;
                    self.session = None;
                    break;
                }
                Ok(_) => {}
                Err(TryRecvError::Disconnected) => {
                    self.session = None;
                    self.status = "The Live session has closed.".into();
                    self.stopping = false;
                    break;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, show_live: &mut bool) {
        Frame::new()
            .fill(BACK)
            .inner_margin(Margin::symmetric(15, 12))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.horizontal(|ui| {
                    let name = ui.add(
                        egui::Label::new(RichText::new("Skydeck").color(INK).strong().size(19.0))
                            .sense(egui::Sense::drag()),
                    );
                    if name.drag_started() {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }
                    ui.label(RichText::new("Live").color(GREEN).size(12.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .button(RichText::new("×").size(15.0).color(INK))
                            .clicked()
                        {
                            self.stop();
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if ui
                            .add_enabled(
                                !self.active(),
                                Button::new(RichText::new("Local mode").color(SECONDARY))
                                    .fill(CARD),
                            )
                            .clicked()
                        {
                            *show_live = false;
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(
                                [480.0, 330.0].into(),
                            ));
                        }
                    });
                });

                ui.add_space(10.0);
                Frame::new()
                    .fill(CARD)
                    .stroke(Stroke::new(1.0, EDGE))
                    .corner_radius(12)
                    .inner_margin(Margin::symmetric(11, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let status = if self.status.is_empty() {
                                "Your microphone and shared screen will be sent to Gemini."
                            } else {
                                &self.status
                            };
                            let status_color = if self.failed {
                                RED
                            } else if self.active() {
                                GREEN
                            } else {
                                SECONDARY
                            };
                            ui.add_sized(
                                [ui.available_width() - 114.0, 36.0],
                                egui::Label::new(
                                    RichText::new(status).size(12.0).color(status_color),
                                )
                                .wrap(),
                            );
                            if self.active() {
                                if ui
                                    .add_enabled(
                                        !self.stopping,
                                        Button::new(
                                            RichText::new("Stop Live").color(BACK).strong(),
                                        )
                                        .fill(RED)
                                        .min_size(Vec2::new(105.0, 32.0)),
                                    )
                                    .clicked()
                                {
                                    self.stop();
                                }
                            } else if ui
                                .add_sized(
                                    [105.0, 32.0],
                                    Button::new(RichText::new("Start Live").color(BACK).strong())
                                        .fill(GREEN),
                                )
                                .clicked()
                            {
                                self.begin(ui.ctx());
                            }
                        });
                    });

                ui.add_space(9.0);
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 8.0) / 2.0;
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let input = if self.input.is_empty() {
                        "The transcript will appear here."
                    } else {
                        &self.input
                    };
                    let output = if self.output.is_empty() {
                        &self.action
                    } else {
                        &self.output
                    };
                    caption(ui, width, "BẠN", input);
                    caption(
                        ui,
                        width,
                        "SKYDECK",
                        if output.is_empty() {
                            "Responses and actions will appear here."
                        } else {
                            output
                        },
                    );
                });
                if !self.action.is_empty() && !self.output.is_empty() {
                    ui.add(
                        egui::Label::new(RichText::new(&self.action).size(11.0).color(GREEN))
                            .truncate(),
                    );
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let edit = ui.add_sized(
                        [ui.available_width() - 76.0, 28.0],
                        TextEdit::singleline(&mut self.prompt)
                            .hint_text("Or type a command into the Live session")
                            .char_limit(500),
                    );
                    let enter =
                        edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    let send = ui
                        .add_enabled(
                            self.active() && !self.stopping && !self.prompt.trim().is_empty(),
                            Button::new("Send command").min_size(Vec2::new(66.0, 28.0)),
                        )
                        .clicked();
                    if (send || enter)
                        && !self.prompt.trim().is_empty()
                        && !self.stopping
                        && let Some(session) = &self.session
                    {
                        match session.send_text(self.prompt.clone()) {
                            Ok(()) => self.prompt.clear(),
                            Err(error) => self.action = error.to_string(),
                        }
                    }
                });

                ui.add_space(7.0);
                ui.horizontal(|ui| {
                    if ui.button("Permissions").clicked() {
                        self.permissions = !self.permissions;
                    }
                    if self.active() || self.frames > 0 {
                        let tokens = self
                            .tokens
                            .map_or_else(String::new, |n| format!("  ·  {n} token"));
                        ui.label(
                            RichText::new(format!(
                                "{} frames  ·  {} mic packets{tokens}",
                                self.frames, self.audio
                            ))
                            .size(11.0)
                            .color(SECONDARY),
                        );
                    }
                });
                if self.permissions {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Choose a screen when Live starts.")
                                .color(SECONDARY)
                                .size(11.0),
                        );
                        let result = if ui.button("Mouse control").clicked() {
                            native::request_control()
                        } else {
                            Ok(())
                        };
                        if let Err(error) = result {
                            self.status = error.to_string();
                            self.failed = true;
                        }
                    });
                }
            });
    }
}

fn caption(ui: &mut egui::Ui, width: f32, label: &str, text: &str) {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, EDGE))
        .corner_radius(9)
        .inner_margin(Margin::symmetric(9, 7))
        .show(ui, |ui| {
            ui.set_width(width - 20.0);
            ui.set_min_height(61.0);
            ui.label(RichText::new(label).color(SECONDARY).strong().size(9.0));
            egui::ScrollArea::vertical()
                .id_salt(label)
                .max_height(43.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(text).color(INK).size(12.0)).wrap());
                });
        });
}

fn append(buffer: &mut String, text: &str) {
    buffer.push_str(text);
    if buffer.len() > 3200 {
        let start = buffer.ceil_char_boundary(buffer.len() - 2600);
        buffer.drain(..start);
    }
}
