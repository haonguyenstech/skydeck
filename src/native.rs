use anyhow::{Context, Result, anyhow, bail};
use libloading::Library;
use serde::Deserialize;
use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_char},
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

type Callback = extern "C" fn(u64, i32, *const c_char);
pub type IntentCallback = extern "C" fn(*const c_char);
/// Wakes whoever polls a session's events (egui repaint, shell controller).
pub type Waker = std::sync::Arc<dyn Fn() + Send + Sync>;
type StartVoice = unsafe extern "C" fn(*const c_char, u64, Callback);
type VoiceFile = unsafe extern "C" fn(*const c_char, *const c_char, u64, Callback);
type StopVoice = unsafe extern "C" fn(u64, i32);
type Scan = unsafe extern "C" fn(u32, u64, Callback);
type ScanFile = unsafe extern "C" fn(*const c_char, u64, Callback);

struct Bridge {
    _library: Library,
    start_voice: StartVoice,
    stop_voice: StopVoice,
    voice_file: VoiceFile,
    scan: Scan,
    scan_file: ScanFile,
    front_window: unsafe extern "C" fn() -> u32,
    front_matches: unsafe extern "C" fn(*const c_char) -> i32,
    verify: unsafe extern "C" fn(u32, f64, f64) -> i32,
    request_screen: unsafe extern "C" fn(),
    request_control: unsafe extern "C" fn(),
    ui_run: unsafe extern "C" fn(IntentCallback),
    ax_locate: unsafe extern "C" fn(*const c_char, f64, f64, *mut f64) -> i32,
    text_needs_paste: unsafe extern "C" fn() -> i32,
    ax_press: unsafe extern "C" fn(*const c_char, *const c_char, *mut f64) -> i32,
    paste_text: unsafe extern "C" fn(*const c_char) -> i32,
    ui_state: unsafe extern "C" fn(*const c_char),
    ui_pointer: unsafe extern "C" fn(f64, f64, i32, *const c_char) -> i32,
    ui_review: unsafe extern "C" fn(*const c_char, i32, f64, f64) -> i32,
    ui_ink: unsafe extern "C" fn(*const c_char),
    window_center: unsafe extern "C" fn(f64, f64, f64, f64, *mut f64) -> i32,
    key_get: unsafe extern "C" fn(*const c_char, *mut u8, i32) -> i32,
}

static BRIDGE: OnceLock<Result<Bridge, String>> = OnceLock::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static SUBSCRIPTIONS: OnceLock<Mutex<HashMap<u64, Subscription>>> = OnceLock::new();

struct Subscription {
    sender: Sender<Event>,
    wake: Option<Waker>,
}

pub enum Event {
    Partial(String),
    Final(String),
    Error(String),
    Listening(String),
}

pub struct Session {
    id: u64,
    pub events: Receiver<Event>,
}

#[derive(Deserialize)]
pub struct Reading {
    pub window: u32,
    pub labels: Vec<Label>,
}

#[derive(Deserialize)]
pub struct Label {
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Bridge {
    fn load() -> Result<Self> {
        let exe = std::env::current_exe()?;
        let installed = exe
            .parent()
            .and_then(|path| path.parent())
            .map(|path| path.join("Frameworks/libskydeck_native.dylib"));
        let path = installed
            .filter(|path| path.is_file())
            .unwrap_or_else(|| PathBuf::from(env!("SKYDECK_NATIVE_DYLIB")));
        unsafe {
            let library = Library::new(&path).context("Couldn't load the macOS bridge")?;
            Ok(Self {
                start_voice: *library.get(b"sky_voice_start")?,
                stop_voice: *library.get(b"sky_voice_stop")?,
                voice_file: *library.get(b"sky_voice_file")?,
                scan: *library.get(b"sky_scan")?,
                scan_file: *library.get(b"sky_scan_file")?,
                front_window: *library.get(b"sky_front_window")?,
                front_matches: *library.get(b"sky_front_matches")?,
                verify: *library.get(b"sky_verify_point")?,
                request_screen: *library.get(b"sky_request_screen")?,
                request_control: *library.get(b"sky_request_control")?,
                ui_run: *library.get(b"sky_ui_run")?,
                ax_locate: *library.get(b"sky_ax_locate")?,
                text_needs_paste: *library.get(b"sky_text_needs_paste")?,
                ax_press: *library.get(b"sky_ax_press")?,
                paste_text: *library.get(b"sky_paste_text")?,
                ui_state: *library.get(b"sky_ui_state")?,
                ui_pointer: *library.get(b"sky_ui_pointer")?,
                ui_review: *library.get(b"sky_ui_review")?,
                ui_ink: *library.get(b"sky_ui_ink")?,
                window_center: *library.get(b"sky_window_center")?,
                key_get: *library.get(b"sky_key_get")?,
                _library: library,
            })
        }
    }
}

fn bridge() -> Result<&'static Bridge> {
    BRIDGE
        .get_or_init(|| Bridge::load().map_err(|error| format!("{error:#}")))
        .as_ref()
        .map_err(|error| anyhow!("{error}"))
}

impl Session {
    fn new(wake: Option<Waker>) -> Result<Self> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (sender, events) = mpsc::channel();
        SUBSCRIPTIONS
            .get_or_init(Default::default)
            .lock()
            .map_err(|_| anyhow!("Couldn't create the native session"))?
            .insert(id, Subscription { sender, wake });
        Ok(Self { id, events })
    }

    pub fn finish_voice(&self, cancel: bool) {
        if let Ok(bridge) = bridge() {
            unsafe { (bridge.stop_voice)(self.id, i32::from(cancel)) };
        }
    }

    fn wait(self, cancel: &AtomicBool, timeout: Duration) -> Result<String> {
        let deadline = Instant::now() + timeout;
        loop {
            if cancel.load(Ordering::Acquire) {
                bail!("Stopped before the mouse action.");
            }
            if Instant::now() >= deadline {
                bail!("Screen reading timed out.");
            }
            match self.events.recv_timeout(Duration::from_millis(60)) {
                Ok(Event::Final(text)) => return Ok(text),
                Ok(Event::Error(text)) => bail!("{text}"),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("The screen-reading session has closed.")
                }
                _ => {}
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(map) = SUBSCRIPTIONS.get()
            && let Ok(mut sessions) = map.lock()
        {
            sessions.remove(&self.id);
        }
    }
}

extern "C" fn emit(id: u64, kind: i32, text: *const c_char) {
    if text.is_null() {
        return;
    }
    let text = unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned();
    let event = match kind {
        0 => Event::Partial(text),
        1 => Event::Final(text),
        2 => Event::Error(text),
        3 => Event::Listening(text),
        _ => return,
    };
    if let Some(map) = SUBSCRIPTIONS.get()
        && let Ok(sessions) = map.lock()
        && let Some(sub) = sessions.get(&id)
    {
        let _ = sub.sender.send(event);
        if let Some(wake) = &sub.wake {
            wake();
        }
    }
}

pub fn start_voice(locale: &str, wake: Waker) -> Result<Session> {
    let bridge = bridge()?;
    let locale = CString::new(locale)?;
    let session = Session::new(Some(wake))?;
    unsafe { (bridge.start_voice)(locale.as_ptr(), session.id, emit) };
    Ok(session)
}

pub fn voice_file(path: &str, locale: &str) -> Result<String> {
    let bridge = bridge()?;
    let locale = CString::new(locale)?;
    let path = CString::new(path)?;
    let session = Session::new(None)?;
    unsafe { (bridge.voice_file)(path.as_ptr(), locale.as_ptr(), session.id, emit) };
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        match session.events.try_recv() {
            Ok(Event::Final(text)) => return Ok(text),
            Ok(Event::Error(text)) => bail!("{text}"),
            _ => {}
        }
        use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
        CFRunLoop::run_in_mode(
            unsafe { kCFRunLoopDefaultMode },
            Duration::from_millis(50),
            true,
        );
    }
    bail!("Audio file recognition timed out.")
}

pub fn front_window() -> Result<u32> {
    let window = unsafe { (bridge()?.front_window)() };
    if window == 0 {
        bail!("No actionable window found.");
    }
    Ok(window)
}

/// Reads a key Skydeck saved in its own Keychain item (never prompts; None when absent
/// or when this binary is not the signed app that owns the item).
pub fn key_get(service: &str) -> Option<String> {
    let bridge = bridge().ok()?;
    let service = CString::new(service).ok()?;
    let mut buffer = vec![0_u8; 4096];
    let length = unsafe { (bridge.key_get)(service.as_ptr(), buffer.as_mut_ptr(), 4096) };
    let length = usize::try_from(length)
        .ok()
        .filter(|n| *n > 0 && *n <= 4096)?;
    buffer.truncate(length);
    let key = String::from_utf8(buffer).ok()?.trim().to_owned();
    (!key.is_empty()).then_some(key)
}

/// Center (slightly low) of the focused app's window inside the given display rect.
pub fn front_window_center(x: f64, y: f64, width: f64, height: f64) -> Option<(f64, f64)> {
    let bridge = bridge().ok()?;
    let mut out = [0.0_f64; 2];
    (unsafe { (bridge.window_center)(x, y, width, height, out.as_mut_ptr()) } == 1)
        .then_some((out[0], out[1]))
}

pub fn front_matches(bundle: &str) -> Result<bool> {
    let bundle = CString::new(bundle)?;
    Ok(unsafe { (bridge()?.front_matches)(bundle.as_ptr()) != 0 })
}

pub fn verify(window: u32, x: f64, y: f64) -> Result<bool> {
    Ok(unsafe { (bridge()?.verify)(window, x, y) != 0 })
}

pub fn scan(window: u32, cancel: &AtomicBool) -> Result<Reading> {
    let bridge = bridge()?;
    let session = Session::new(None)?;
    unsafe { (bridge.scan)(window, session.id, emit) };
    let data = session.wait(cancel, Duration::from_secs(4))?;
    Ok(serde_json::from_str(&data)?)
}

pub fn scan_file(path: &str) -> Result<Reading> {
    let bridge = bridge()?;
    let session = Session::new(None)?;
    let path = CString::new(path)?;
    unsafe { (bridge.scan_file)(path.as_ptr(), session.id, emit) };
    let data = session.wait(&AtomicBool::new(false), Duration::from_secs(4))?;
    Ok(serde_json::from_str(&data)?)
}

pub fn request_screen() -> Result<()> {
    unsafe { (bridge()?.request_screen)() };
    Ok(())
}

pub fn request_control() -> Result<()> {
    unsafe { (bridge()?.request_control)() };
    Ok(())
}

/// Runs the native glass shell on the main thread. Only returns if AppKit stops.
pub fn ui_run(callback: IntentCallback) -> Result<()> {
    let bridge = bridge()?;
    unsafe { (bridge.ui_run)(callback) };
    Ok(())
}

/// Pushes a JSON state snapshot to the glass shell (thread-safe).
pub fn ui_state(json: &str) {
    if let (Ok(bridge), Ok(json)) = (bridge(), CString::new(json)) {
        unsafe { (bridge.ui_state)(json.as_ptr()) };
    }
}

/// Animates the agent cursor. `kind`: 0 fly, 1 click, 2 scroll. Returns the flight time
/// in milliseconds the caller should wait before posting the real event (0 without UI).
pub fn ui_pointer(x: f64, y: f64, kind: i32, label: &str) -> u64 {
    let Ok(bridge) = bridge() else { return 0 };
    let label = CString::new(label.replace('\0', "")).unwrap_or_default();
    let ms = unsafe { (bridge.ui_pointer)(x, y, kind, label.as_ptr()) };
    u64::try_from(ms).unwrap_or(0)
}

/// Outcome of a confirm countdown shown before a consequential action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Review {
    /// The user pressed Tab / "Act now".
    Now,
    /// The countdown ran out without objection.
    Expired,
    Cancelled,
    /// No glass UI (CLI): nothing was shown.
    Unavailable,
}

/// Shows the review countdown and blocks until the user acts or it expires.
/// Must not be called on the main thread.
pub fn ui_review(label: &str, ms: u32, point: Option<(f64, f64)>) -> Review {
    let Ok(bridge) = bridge() else {
        return Review::Unavailable;
    };
    let label = CString::new(label.replace('\0', "")).unwrap_or_default();
    let (x, y) = point.unwrap_or((-1.0, -1.0));
    let ms = i32::try_from(ms).unwrap_or(i32::MAX);
    match unsafe { (bridge.ui_review)(label.as_ptr(), ms, x, y) } {
        1 => Review::Now,
        2 => Review::Expired,
        0 => Review::Cancelled,
        _ => Review::Unavailable,
    }
}

/// Sends one ink command (`{"op":"text"|"pen"|"clear", ...}`, global points) to the overlay.
pub fn ui_ink(command: &serde_json::Value) {
    if let (Ok(bridge), Ok(json)) = (bridge(), CString::new(command.to_string())) {
        unsafe { (bridge.ui_ink)(json.as_ptr()) };
    }
}

/// Center of the frontmost app's accessibility element named `label`, nearest to
/// (x, y), in global screen points.
/// Partial matches (the element's name only contains the label) must also lie within
/// 220 points of the estimate; exact matches may be anywhere the caller allows.
pub fn ax_locate(label: &str, x: f64, y: f64) -> Option<(f64, f64)> {
    let bridge = bridge().ok()?;
    let label = CString::new(label.replace('\0', "")).ok()?;
    let mut out = [0.0f64; 3];
    let found = unsafe { (bridge.ax_locate)(label.as_ptr(), x, y, out.as_mut_ptr()) };
    if found != 1 || !out.iter().all(|v| v.is_finite()) {
        return None;
    }
    let exact = out[2] == 0.0;
    (exact || (out[0] - x).hypot(out[1] - y) <= 220.0).then_some((out[0], out[1]))
}

/// True when an input method would rewrite synthetic keystrokes (e.g. XKey Telex).
pub fn text_needs_paste() -> bool {
    bridge().is_ok_and(|bridge| unsafe { (bridge.text_needs_paste)() } == 1)
}

/// Pastes text with ⌘V, restoring the user's pasteboard afterwards. Must not be called
/// from the main thread.
pub fn paste_text(text: &str) -> Result<()> {
    let bridge = bridge()?;
    let text = CString::new(text.replace('\0', ""))?;
    if unsafe { (bridge.paste_text)(text.as_ptr()) } != 1 {
        bail!("macOS couldn't paste the text.");
    }
    Ok(())
}

pub enum Press {
    NotFound,
    Done((f64, f64)),
    Selected((f64, f64)),
}

/// Presses the named control of the app `bundle` via Accessibility (AXPress).
pub fn ax_press(bundle: &str, label: &str) -> Press {
    let (Ok(bridge), Ok(bundle), Ok(label)) = (bridge(), CString::new(bundle), CString::new(label))
    else {
        return Press::NotFound;
    };
    let mut out = [f64::NAN; 2];
    match unsafe { (bridge.ax_press)(bundle.as_ptr(), label.as_ptr(), out.as_mut_ptr()) } {
        2 => Press::Selected((out[0], out[1])),
        1 => Press::Done((out[0], out[1])),
        _ => Press::NotFound,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn loads_all_required_native_symbols() {
        assert!(super::Bridge::load().is_ok());
    }
}
