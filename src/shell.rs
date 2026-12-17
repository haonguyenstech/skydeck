//! Controller behind the native glass shell (native/Glass.swift).
//!
//! AppKit owns the main thread; this controller runs on its own thread, receives user
//! intents as JSON from Swift, drives the Live / local engines and pushes one JSON
//! state snapshot back whenever something visible changes.

use crate::{
    agent::{Engine, Outcome},
    live::{self, Provider, Update},
    native::{self, Event, Waker},
};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    ffi::{CStr, c_char},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    },
    time::{Duration, Instant},
};

enum Message {
    Intent(Value),
    Wake,
}

static INBOX: OnceLock<Sender<Message>> = OnceLock::new();

extern "C" fn on_intent(json: *const c_char) {
    if json.is_null() {
        return;
    }
    let bytes = unsafe { CStr::from_ptr(json) }.to_bytes();
    if std::env::var_os("SKYDECK_DEBUG").is_some() {
        eprintln!("[skydeck] intent {}", String::from_utf8_lossy(bytes));
    }
    if let (Some(inbox), Ok(value)) = (INBOX.get(), serde_json::from_slice(bytes)) {
        let _ = inbox.send(Message::Intent(value));
    }
}

pub fn launch() -> Result<()> {
    let (send, inbox) = mpsc::channel();
    let wake_send = send.clone();
    let wake: Waker = Arc::new(move || {
        let _ = wake_send.send(Message::Wake);
    });
    let _ = INBOX.set(send);
    std::thread::spawn(move || Controller::new(wake).run(inbox));
    native::ui_run(on_intent)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Live,
    Local,
}

struct Job {
    prompt: String,
    cancel: Arc<AtomicBool>,
}

struct Controller {
    wake: Waker,
    mode: Mode,
    provider: Provider,
    english: bool,
    // Live
    live: Option<live::Session>,
    stopping: bool,
    listening: bool,
    status: String,
    frames: u32,
    audio: u32,
    tokens: Option<u64>,
    level: f32,
    // Local
    jobs: Sender<Job>,
    finished: Receiver<Result<Outcome>>,
    running: Option<Arc<AtomicBool>>,
    voice: Option<native::Session>,
    voice_listening: bool,
    // Shared activity
    you: String,
    reply: String,
    action: String,
    action_state: &'static str,
    error: String,
    metrics: String,
    input_at: Option<Instant>,
    output_at: Option<Instant>,
    action_at: Option<Instant>,
    published: String,
    // Settings → Khoá API
    keys: Value,
    key_tests: Arc<std::sync::Mutex<serde_json::Map<String, Value>>>,
}

impl Controller {
    fn new(wake: Waker) -> Self {
        let (jobs, work) = mpsc::channel::<Job>();
        let (done, finished) = mpsc::channel();
        let job_wake = wake.clone();
        std::thread::spawn(move || {
            let mut engine = None;
            while let Ok(job) = work.recv() {
                if engine.is_none() {
                    engine = Engine::new().ok();
                }
                let outcome = match &mut engine {
                    Some(engine) => engine.run(&job.prompt, false, false, true, &job.cancel),
                    None => Err(anyhow::anyhow!("Không khởi tạo được kết nối DeepSeek.")),
                };
                if done.send(outcome).is_err() {
                    break;
                }
                job_wake();
            }
        });
        Self {
            wake,
            mode: Mode::Live,
            provider: load_provider(),
            english: false,
            live: None,
            stopping: false,
            listening: false,
            status: String::new(),
            frames: 0,
            audio: 0,
            tokens: None,
            level: 0.0,
            jobs,
            finished,
            running: None,
            voice: None,
            voice_listening: false,
            you: String::new(),
            reply: String::new(),
            action: String::new(),
            action_state: "",
            error: String::new(),
            metrics: String::new(),
            input_at: None,
            output_at: None,
            action_at: None,
            published: String::new(),
            keys: crate::keys::status(),
            key_tests: Arc::default(),
        }
    }

    fn active(&self) -> bool {
        self.live.is_some() || self.running.is_some() || self.voice.is_some()
    }

    fn run(mut self, inbox: Receiver<Message>) {
        loop {
            // Time-based phases (hearing → thinking → listening) need a steady tick
            // while something is running; idle waits only for messages.
            let testing = self
                .key_tests
                .lock()
                .is_ok_and(|tests| tests.values().any(|v| v == "checking"));
            let tick = if self.active() || testing {
                Duration::from_millis(90)
            } else {
                Duration::from_secs(2)
            };
            match inbox.recv_timeout(tick) {
                Ok(message) => self.receive(message),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            while let Ok(message) = inbox.try_recv() {
                self.receive(message);
            }
            self.poll_live();
            self.poll_voice();
            self.poll_job();
            self.publish();
        }
    }

    fn receive(&mut self, message: Message) {
        let Message::Intent(intent) = message else {
            return;
        };
        let text = |key: &str| intent.get(key).and_then(Value::as_str).unwrap_or_default();
        match text("type") {
            "submit" => self.submit(text("text").to_owned()),
            "settings_opened" => self.keys = crate::keys::status(),
            "keys_changed" => {
                crate::keys::changed();
                self.keys = crate::keys::status();
                if let Ok(mut tests) = self.key_tests.lock() {
                    tests.clear();
                }
                if let Some(service) = crate::keys::Service::parse(text("test")) {
                    self.test_key(service);
                }
            }
            "test_key" => {
                if let Some(service) = crate::keys::Service::parse(text("provider")) {
                    self.test_key(service);
                }
            }
            "mic" => self.mic(),
            "stop" => self.stop(),
            "clear" if !self.active() => {
                native::ui_ink(&serde_json::json!({"op": "clear"}));
                self.clear();
            }
            "mode" if !self.active() => {
                self.mode = if text("value") == "local" {
                    Mode::Local
                } else {
                    Mode::Live
                };
                self.clear();
            }
            "provider" if !self.active() => {
                self.provider = if text("value") == "gemini" {
                    Provider::Gemini
                } else {
                    Provider::OpenAi
                };
                save_provider(self.provider);
                self.clear();
            }
            "english" => self.english = intent.get("value").and_then(Value::as_bool) == Some(true),
            "quit" => {
                self.stop();
                std::thread::sleep(Duration::from_millis(150));
                std::process::exit(0);
            }
            _ => {}
        }
    }

    fn clear(&mut self) {
        self.you.clear();
        self.reply.clear();
        self.action.clear();
        self.action_state = "";
        self.error.clear();
        self.metrics.clear();
        self.input_at = None;
        self.output_at = None;
        self.action_at = None;
    }

    fn submit(&mut self, prompt: String) {
        let prompt = prompt.trim().to_owned();
        if prompt.is_empty() {
            return;
        }
        match self.mode {
            Mode::Live => {
                if self.live.is_none() {
                    self.start_live();
                }
                let Some(session) = &self.live else { return };
                match session.send_text(prompt.clone()) {
                    Ok(()) => {
                        self.you = prompt;
                        self.reply.clear();
                        self.input_at = Some(Instant::now());
                    }
                    Err(error) => self.error = error.to_string(),
                }
            }
            Mode::Local => {
                if self.running.is_some() {
                    return;
                }
                self.clear();
                self.you.clone_from(&prompt);
                let cancel = Arc::new(AtomicBool::new(false));
                match self.jobs.send(Job {
                    prompt,
                    cancel: cancel.clone(),
                }) {
                    Ok(()) => {
                        self.running = Some(cancel);
                        self.input_at = Some(Instant::now());
                    }
                    Err(_) => self.error = "Không chạy được tác vụ.".into(),
                }
            }
        }
    }

    fn start_live(&mut self) {
        self.clear();
        self.status = "Đang kết nối…".into();
        self.stopping = false;
        self.listening = false;
        self.frames = 0;
        self.audio = 0;
        self.tokens = None;
        self.level = 0.0;
        self.live = Some(live::Session::start(self.provider, self.wake.clone()));
    }

    fn mic(&mut self) {
        match self.mode {
            Mode::Live => {
                if self.live.is_some() {
                    self.stop();
                } else {
                    self.start_live();
                }
            }
            Mode::Local => {
                if let Some(voice) = &self.voice {
                    if self.voice_listening {
                        voice.finish_voice(false);
                        self.voice_listening = false;
                        self.status = "Đang hoàn tất câu nói…".into();
                    }
                    return;
                }
                if self.running.is_some() {
                    return;
                }
                let locale = if self.english { "en-US" } else { "vi-VN" };
                self.clear();
                match native::start_voice(locale, self.wake.clone()) {
                    Ok(voice) => {
                        self.voice = Some(voice);
                        self.voice_listening = false;
                        self.status = "Đang mở micro…".into();
                    }
                    Err(error) => self.error = error.to_string(),
                }
            }
        }
    }

    fn stop(&mut self) {
        if let Some(session) = &self.live {
            self.stopping = true;
            self.status = "Đang dừng phiên…".into();
            session.stop();
        }
        if let Some(cancel) = &self.running {
            cancel.store(true, Ordering::Release);
        }
        if let Some(voice) = self.voice.take() {
            voice.finish_voice(true);
            self.voice_listening = false;
        }
    }

    fn poll_live(&mut self) {
        let Some(session) = &self.live else { return };
        let now = Instant::now();
        let mut ended = None;
        loop {
            match session.events.try_recv() {
                Ok(Update::Status(text)) => {
                    if !self.stopping {
                        if text.contains("Đang nghe") {
                            self.listening = true;
                        }
                        crate::trace::line(format!("status {text}"));
                        self.status = text;
                    }
                }
                Ok(Update::ResetInput) => {
                    if !self.you.trim().is_empty() {
                        crate::trace::line(format!("user  «{}»", self.you.trim()));
                    }
                    self.you.clear();
                }
                Ok(Update::Input(text)) => {
                    append(&mut self.you, &text);
                    self.input_at = Some(now);
                }
                Ok(Update::ResetOutput) => {
                    if !self.reply.trim().is_empty() {
                        crate::trace::line(format!("reply «{}»", self.reply.trim()));
                    }
                    self.reply.clear();
                }
                Ok(Update::Output(text)) => {
                    append(&mut self.reply, &text);
                    self.output_at = Some(now);
                }
                Ok(Update::Action(text)) => {
                    self.action_state = classify(&text);
                    self.action = text;
                    self.action_at = Some(now);
                }
                Ok(Update::Counters { audio, frames }) => {
                    self.audio = audio;
                    self.frames = frames;
                }
                Ok(Update::Tokens(tokens)) => self.tokens = Some(tokens),
                Ok(Update::Level(level)) => self.level = level,
                Ok(Update::End(error)) => {
                    crate::trace::line(format!(
                        "end you=«{}» reply=«{}» error={error:?}",
                        self.you.trim(),
                        self.reply.trim()
                    ));
                    ended = Some(error);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    ended = Some(None);
                    break;
                }
            }
        }
        if self.frames > 0 || self.audio > 0 {
            let tokens = self
                .tokens
                .map_or_else(String::new, |n| format!("  ·  {n} token"));
            self.metrics = format!("{} khung  ·  {} gói mic{tokens}", self.frames, self.audio);
        }
        if let Some(error) = ended {
            if let Some(error) = error.filter(|_| !self.stopping) {
                self.error = error;
            }
            self.live = None;
            self.stopping = false;
            self.listening = false;
            self.level = 0.0;
            self.status.clear();
        }
    }

    fn poll_voice(&mut self) {
        let Some(voice) = &self.voice else { return };
        let mut terminal = None;
        while let Ok(event) = voice.events.try_recv() {
            match event {
                Event::Listening(status) => {
                    self.status = status;
                    self.voice_listening = true;
                }
                Event::Partial(text) => {
                    self.you = text;
                    self.input_at = Some(Instant::now());
                }
                event => {
                    terminal = Some(event);
                    break;
                }
            }
        }
        if let Some(event) = terminal {
            self.voice = None;
            self.voice_listening = false;
            self.status.clear();
            match event {
                Event::Final(text) if !text.trim().is_empty() => self.submit(text),
                Event::Error(error) => self.error = error,
                _ => self.error = "Không nghe được câu lệnh.".into(),
            }
        }
    }

    fn poll_job(&mut self) {
        match self.finished.try_recv() {
            Ok(result) => {
                self.running = None;
                match result {
                    Ok(outcome) => {
                        self.reply.clone_from(&outcome.message);
                        self.output_at = Some(Instant::now());
                        self.action_state = if outcome.error.is_some() {
                            "fail"
                        } else {
                            "ok"
                        };
                        if outcome.executed || outcome.error.is_some() {
                            self.action = if outcome.error.is_some() {
                                "Cần kiểm tra lại".into()
                            } else {
                                "Đã thực hiện".into()
                            };
                        }
                        self.metrics = format!(
                            "{}  ·  {} ms  ·  {} token",
                            outcome.source, outcome.duration_ms, outcome.usage.total_tokens
                        );
                    }
                    Err(error) => self.error = error.to_string(),
                }
            }
            Err(TryRecvError::Disconnected) if self.running.is_some() => {
                self.running = None;
                self.error = "Tiến trình xử lý đã dừng.".into();
            }
            _ => {}
        }
    }

    fn phase(&self) -> &'static str {
        let now = Instant::now();
        let within = |at: Option<Instant>, ms: u64| {
            at.is_some_and(|at| now.duration_since(at) < Duration::from_millis(ms))
        };
        match self.mode {
            Mode::Live if self.live.is_some() => {
                if self.stopping {
                    "stopping"
                } else if !self.listening {
                    "connecting"
                } else if (self.action_state == "progress" && within(self.action_at, 12_000))
                    || within(self.action_at, 1_800)
                {
                    "acting"
                } else if within(self.output_at, 1_400) {
                    "speaking"
                } else if within(self.input_at, 1_000) {
                    "hearing"
                } else if self.input_at > self.output_at && within(self.input_at, 7_000) {
                    "thinking"
                } else {
                    "listening"
                }
            }
            Mode::Local if self.voice.is_some() => {
                if within(self.input_at, 900) {
                    "hearing"
                } else if self.voice_listening {
                    "listening"
                } else {
                    "connecting"
                }
            }
            Mode::Local if self.running.is_some() => "thinking",
            _ if !self.error.is_empty() => "error",
            _ => "idle",
        }
    }

    fn test_key(&self, service: crate::keys::Service) {
        let tests = Arc::clone(&self.key_tests);
        if let Ok(mut map) = tests.lock() {
            map.insert(service.id().into(), json!("checking"));
        }
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let outcome = match crate::keys::test(service) {
                Ok(message) => format!("ok:{message}"),
                Err(error) => format!("error:{error:#}"),
            };
            crate::trace::line(format!("key test {} → {outcome}", service.id()));
            if let Ok(mut map) = tests.lock() {
                map.insert(service.id().into(), json!(outcome));
            }
            wake();
        });
    }

    fn publish(&mut self) {
        let mode = if self.mode == Mode::Live {
            "live"
        } else {
            "local"
        };
        let state = json!({
            "mode": mode,
            "phase": self.phase(),
            "status": self.status,
            "you": self.you,
            "reply": self.reply,
            "action": self.action,
            "action_state": self.action_state,
            "error": self.error,
            "metrics": self.metrics,
            "active": self.active(),
            "english": self.english,
            "provider": if self.provider == Provider::OpenAi { "openai" } else { "gemini" },
            "level": if self.live.is_some() { self.level } else { 0.0 },
            "keys": self.keys,
            "key_tests": self.key_tests.lock().map(|tests| Value::Object(tests.clone())).unwrap_or_default(),
        })
        .to_string();
        if state != self.published {
            native::ui_state(&state);
            self.published = state;
        }
    }
}

fn settings_path() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(|home| {
        std::path::PathBuf::from(home).join("Library/Application Support/Skydeck/settings.json")
    })
}

/// Saved Live engine; defaults to OpenAI when an OpenAI key is available.
fn load_provider() -> Provider {
    let saved = settings_path()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| {
            value
                .get("provider")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    match saved.as_deref() {
        Some("gemini") => Provider::Gemini,
        Some("openai") => Provider::OpenAi,
        _ if crate::openai_rt::has_credential() => Provider::OpenAi,
        _ => Provider::Gemini,
    }
}

fn save_provider(provider: Provider) {
    let Some(path) = settings_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let value = if provider == Provider::OpenAi {
        "openai"
    } else {
        "gemini"
    };
    let _ = std::fs::write(path, json!({ "provider": value }).to_string());
}

fn classify(action: &str) -> &'static str {
    let action = action.trim();
    if action.ends_with('…') || action.ends_with("...") {
        "progress"
    } else if action.starts_with("Đã dừng")
        || action.starts_with("Đã huỷ")
        || action.starts_with("Đã xử lý yêu cầu")
    {
        "fail"
    } else if action.starts_with("Đã") || action.contains("đang ở trước") {
        "ok"
    } else {
        "fail"
    }
}

fn append(buffer: &mut String, text: &str) {
    buffer.push_str(text);
    if buffer.len() > 3200 {
        let start = buffer.ceil_char_boundary(buffer.len() - 2600);
        buffer.drain(..start);
    }
}

#[cfg(test)]
mod tests {
    use super::classify;

    #[test]
    fn classifies_action_messages() {
        assert_eq!(
            classify("Đang đưa Teams ra trước và tìm Calendar…"),
            "progress"
        );
        assert_eq!(classify("Đã gửi cú bấm vào «Calendar»."), "ok");
        assert_eq!(classify("Microsoft Teams đang ở trước."), "ok");
        assert_eq!(classify("Không thấy icon Calendar trên Teams."), "fail");
    }
}
