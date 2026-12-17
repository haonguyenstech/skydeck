use crate::{
    agent::{Engine, Outcome},
    native::{self, Event, Session},
};
use anyhow::Result;
use core_graphics::display::CGDisplay;
use eframe::egui::{
    self, Align, Button, Color32, Context, Frame, Layout, Margin, RichText, Stroke, TextEdit,
    ViewportBuilder,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender, TryRecvError},
};

const INK: Color32 = Color32::from_rgb(21, 34, 35);
const MUTED: Color32 = Color32::from_rgb(75, 96, 94);
const PAPER: Color32 = Color32::from_rgb(244, 248, 245);
const ACCENT: Color32 = Color32::from_rgb(173, 243, 181);
const LINE: Color32 = Color32::from_rgb(211, 225, 217);

pub fn repaint(ctx: &Context) -> native::Waker {
    let ctx = ctx.clone();
    Arc::new(move || ctx.request_repaint())
}

pub fn launch() -> Result<()> {
    let bounds = CGDisplay::main().bounds();
    let position = [
        (bounds.origin.x + (bounds.size.width - 480.0) / 2.0) as f32,
        (bounds.origin.y + 54.0) as f32,
    ];
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Skydeck")
            .with_inner_size([480.0, 278.0])
            .with_position(position)
            .with_min_inner_size([460.0, 250.0])
            .with_decorations(false)
            .with_always_on_top()
            .with_active(false),
        ..Default::default()
    };
    eframe::run_native(
        "Skydeck",
        options,
        Box::new(|cc| Ok(Box::new(Deck::new(&cc.egui_ctx)))),
    )
    .map_err(|error| anyhow::anyhow!("Skydeck failed to start: {error}"))
}

struct Job {
    prompt: String,
    force_model: bool,
    cancel: Arc<AtomicBool>,
}

struct Deck {
    prompt: String,
    force_model: bool,
    jobs: Sender<Job>,
    finished: Receiver<Result<Outcome>>,
    running: Option<Arc<AtomicBool>>,
    result: Option<Result<Outcome>>,
    voice: Option<Session>,
    voice_status: String,
    voice_listening: bool,
    english: bool,
    permissions: bool,
    live: crate::live_ui::Panel,
    show_live: bool,
}

impl Deck {
    fn new(ctx: &Context) -> Self {
        let (jobs, work) = mpsc::channel::<Job>();
        let (done, finished) = mpsc::channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let mut engine = Engine::new().ok();
            while let Ok(job) = work.recv() {
                let outcome = match &mut engine {
                    Some(engine) => {
                        engine.run(&job.prompt, job.force_model, false, true, &job.cancel)
                    }
                    None => Err(anyhow::anyhow!("Couldn't set up the connection.")),
                };
                if done.send(outcome).is_err() {
                    break;
                }
                repaint.request_repaint();
            }
        });

        let mut fonts = egui::FontDefinitions::default();
        if let Ok(font) = std::fs::read("/System/Library/Fonts/Supplemental/Arial.ttf") {
            fonts.font_data.insert(
                "system_arial".into(),
                egui::FontData::from_owned(font).into(),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "system_arial".into());
        }
        ctx.set_fonts(fonts);
        ctx.set_visuals(egui::Visuals::light());

        Self {
            prompt: String::new(),
            force_model: false,
            jobs,
            finished,
            running: None,
            result: None,
            voice: None,
            voice_status: String::new(),
            voice_listening: false,
            english: false,
            permissions: false,
            live: crate::live_ui::Panel::default(),
            show_live: true,
        }
    }

    fn submit(&mut self, prompt: String) {
        if self.running.is_some() || prompt.trim().is_empty() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        match self.jobs.send(Job {
            prompt,
            force_model: self.force_model,
            cancel: cancel.clone(),
        }) {
            Ok(()) => {
                self.result = None;
                self.running = Some(cancel);
            }
            Err(_) => self.result = Some(Err(anyhow::anyhow!("Couldn't run the task."))),
        }
    }

    fn voice_button(&mut self, ctx: &Context) {
        if let Some(voice) = &self.voice {
            if self.voice_listening {
                voice.finish_voice(false);
                self.voice_listening = false;
                self.voice_status = "Finishing your sentence…".into();
            }
            return;
        }
        if self.running.is_some() {
            return;
        }
        let locale = if self.english { "en-US" } else { "vi-VN" };
        match native::start_voice(locale, repaint(ctx)) {
            Ok(voice) => {
                self.voice = Some(voice);
                self.voice_status = "Opening the microphone…".into();
                self.voice_listening = false;
                self.prompt.clear();
                self.result = None;
            }
            Err(error) => self.result = Some(Err(error)),
        }
    }

    fn poll_voice(&mut self) {
        let Some(voice) = &self.voice else { return };
        let mut terminal = None;
        while let Ok(event) = voice.events.try_recv() {
            match event {
                Event::Listening(status) => {
                    self.voice_status = status;
                    self.voice_listening = true;
                }
                Event::Partial(text) => self.prompt = text,
                event => {
                    terminal = Some(event);
                    break;
                }
            }
        }
        if let Some(event) = terminal {
            self.voice = None;
            self.voice_listening = false;
            match event {
                Event::Final(text) if !text.trim().is_empty() => {
                    self.prompt = text.clone();
                    self.submit(text);
                }
                Event::Error(error) => self.result = Some(Err(anyhow::anyhow!("{error}"))),
                _ => self.result = Some(Err(anyhow::anyhow!("Couldn't hear the command."))),
            }
        }
    }

    fn composer(&mut self, ui: &mut egui::Ui) {
        let busy = self.running.is_some() || self.voice.is_some();
        let command = Frame::new()
            .fill(INK)
            .corner_radius(15)
            .inner_margin(Margin::symmetric(11, 10))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let text_width = (ui.available_width() - 146.0).max(130.0);
                    let response = ui.add_sized(
                        [text_width, 38.0],
                        TextEdit::singleline(&mut self.prompt)
                            .hint_text(
                                RichText::new("What do you want to do?")
                                    .color(Color32::from_rgb(175, 193, 189)),
                            )
                            .text_color(Color32::WHITE)
                            .background_color(Color32::from_rgb(36, 53, 53))
                            .font(egui::FontId::proportional(16.0))
                            .char_limit(600),
                    );
                    let enter =
                        response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let voice_label = if self.voice_listening {
                        "Xong"
                    } else if self.voice.is_some() {
                        "Wait…"
                    } else {
                        "Speak"
                    };
                    let voice_clicked = ui
                        .add_enabled_ui(
                            self.running.is_none()
                                && (self.voice.is_none() || self.voice_listening),
                            |ui| {
                                ui.add_sized(
                                    [56.0, 38.0],
                                    Button::new(RichText::new(voice_label).strong().color(INK))
                                        .fill(ACCENT),
                                )
                                .clicked()
                            },
                        )
                        .inner;
                    if voice_clicked {
                        self.voice_button(ui.ctx());
                        return false;
                    }
                    if busy {
                        if ui
                            .add_sized(
                                [74.0, 38.0],
                                Button::new(RichText::new("Stop").strong().color(INK))
                                    .fill(Color32::from_rgb(244, 211, 174)),
                            )
                            .clicked()
                        {
                            self.cancel_current();
                        }
                        false
                    } else {
                        ui.add_enabled_ui(!self.prompt.trim().is_empty(), |ui| {
                            ui.add_sized(
                                [74.0, 38.0],
                                Button::new(RichText::new("Run").strong().color(INK)).fill(ACCENT),
                            )
                            .clicked()
                        })
                        .inner
                            || enter
                    }
                })
                .inner
            })
            .inner;
        if command {
            self.submit(self.prompt.clone());
        }
    }

    fn cancel_current(&mut self) {
        if let Some(cancel) = &self.running {
            cancel.store(true, Ordering::Release);
        }
        if let Some(voice) = self.voice.take() {
            voice.finish_voice(true);
            self.voice_listening = false;
            self.result = Some(Err(anyhow::anyhow!("Stopped listening.")));
        }
    }

    fn status(&self, ui: &mut egui::Ui) {
        let error_text;
        let (label, detail, metrics) = if self.voice.is_some() {
            ("MICRO", self.voice_status.as_str(), String::new())
        } else if let Some(cancel) = &self.running {
            (
                if cancel.load(Ordering::Acquire) {
                    "STOPPING"
                } else {
                    "PROCESSING"
                },
                "Analyzing or running the command.",
                String::new(),
            )
        } else {
            match &self.result {
                Some(Ok(result)) => (
                    if result.error.is_some() {
                        "CẦN KIỂM TRA"
                    } else {
                        "KẾT QUẢ"
                    },
                    result.message.as_str(),
                    format!(
                        "{}  ·  {} ms  ·  {} token",
                        result.source, result.duration_ms, result.usage.total_tokens
                    ),
                ),
                Some(Err(error)) => {
                    error_text = error.to_string();
                    ("CẦN KIỂM TRA", error_text.as_str(), String::new())
                }
                None => (
                    "SẴN SÀNG",
                    "Click Speak, then try: “Open Teams”.",
                    String::new(),
                ),
            }
        };
        Frame::new()
            .fill(Color32::WHITE)
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(10)
            .inner_margin(Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(label).color(MUTED).size(10.0).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(metrics).color(MUTED).size(11.0));
                    });
                });
                egui::ScrollArea::vertical()
                    .max_height(48.0)
                    .show(ui, |ui| {
                        ui.label(RichText::new(detail).color(INK).size(13.0));
                    });
            });
    }
}

impl eframe::App for Deck {
    fn logic(&mut self, _: &Context, _: &mut eframe::Frame) {
        self.live.poll();
        self.poll_voice();
        match self.finished.try_recv() {
            Ok(result) => {
                self.running = None;
                self.result = Some(result);
            }
            Err(TryRecvError::Disconnected) if self.running.is_some() => {
                self.running = None;
                self.result = Some(Err(anyhow::anyhow!("The processing task has stopped.")));
            }
            _ => {}
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.live.stop();
            self.cancel_current();
        }
        if self.show_live {
            self.live.show(ui, &mut self.show_live);
            return;
        }
        Frame::new()
            .fill(PAPER)
            .inner_margin(Margin::symmetric(18, 14))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Skydeck").size(25.0).strong().color(INK));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("×").clicked() {
                            self.cancel_current();
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if ui
                            .add_enabled(
                                self.running.is_none() && self.voice.is_none(),
                                Button::new("Live"),
                            )
                            .clicked()
                        {
                            self.show_live = true;
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(
                                [480.0, 278.0].into(),
                            ));
                        }
                    });
                });
                ui.add_space(11.0);
                self.composer(ui);
                ui.add_space(11.0);
                self.status(ui);
                ui.add_space(7.0);
                ui.horizontal(|ui| {
                    ui.checkbox(
                        &mut self.force_model,
                        RichText::new("Always use DeepSeek").color(MUTED),
                    );
                    ui.checkbox(
                        &mut self.english,
                        RichText::new("Listen in English").color(MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Permissions").clicked() {
                            self.permissions = !self.permissions;
                        }
                    });
                });
                if self.permissions {
                    ui.horizontal(|ui| {
                        let screen = ui.button("Screen permission").clicked();
                        let mouse = ui.button("Mouse control permission").clicked();
                        let result = if screen {
                            native::request_screen()
                        } else if mouse {
                            native::request_control()
                        } else {
                            Ok(())
                        };
                        if let Err(error) = result {
                            self.result = Some(Err(error));
                        }
                    });
                }
            });
    }
}
