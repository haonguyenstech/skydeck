use anyhow::{Context, Result, anyhow};
use libloading::Library;
use serde::{Deserialize, Serialize};
use std::{
    ffi::{CStr, c_char},
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::mpsc::{self, Receiver, Sender};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Display {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub enum Media {
    Display(Display),
    Audio(String),
    Video(String),
    Error(String),
    Status(String),
}

type Callback = extern "C" fn(u64, i32, *const c_char);

struct Bridge {
    _library: Library,
    start: unsafe extern "C" fn(u64, Callback),
    stop: unsafe extern "C" fn(u64),
    point: unsafe extern "C" fn(u32, f64, f64) -> i32,
    teams: unsafe extern "C" fn(Callback),
}

static BRIDGE: OnceLock<Result<Bridge, String>> = OnceLock::new();
static ACTIVE: Mutex<Option<(u64, Sender<Media>)>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(1);

pub struct Capture(u64);

impl Capture {
    pub fn start() -> Result<(Self, Receiver<Media>)> {
        let bridge = bridge()?;
        let (send, receive) = mpsc::channel(32);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut active = ACTIVE
            .lock()
            .map_err(|_| anyhow!("Couldn't open the capture stream."))?;
        if active.is_some() {
            return Err(anyhow!("A capture session is already running."));
        }
        *active = Some((id, send));
        unsafe { (bridge.start)(id, callback) };
        Ok((Self(id), receive))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE.lock() {
            active.take();
        }
        if let Ok(bridge) = bridge() {
            unsafe { (bridge.stop)(self.0) };
        }
    }
}

fn bridge() -> Result<&'static Bridge> {
    BRIDGE
        .get_or_init(|| load_bridge().map_err(|error| format!("{error:#}")))
        .as_ref()
        .map_err(|error| anyhow!("{error}"))
}

fn load_bridge() -> Result<Bridge> {
    let exe = std::env::current_exe()?;
    let path = exe
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join("Frameworks/libskydeck_native.dylib"))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(env!("SKYDECK_NATIVE_DYLIB")));
    unsafe {
        let library = Library::new(path).context("Couldn't load the macOS capture library")?;
        Ok(Bridge {
            start: *library.get(b"sky_live_start")?,
            stop: *library.get(b"sky_live_stop")?,
            point: *library.get(b"sky_live_point")?,
            teams: *library.get(b"sky_teams_surface")?,
            _library: library,
        })
    }
}

extern "C" fn callback(id: u64, kind: i32, input: *const c_char) {
    if input.is_null() {
        return;
    }
    let Ok(state) = ACTIVE.lock() else { return };
    let Some((current, send)) = state.as_ref() else {
        return;
    };
    if *current != id {
        return;
    }
    let data = unsafe { CStr::from_ptr(input) }
        .to_string_lossy()
        .into_owned();
    let message = match kind {
        10 => match serde_json::from_str(&data) {
            Ok(display) => Media::Display(display),
            Err(_) => Media::Error("Couldn't determine the screen region.".into()),
        },
        11 => Media::Audio(data),
        12 => Media::Video(data),
        13 => Media::Error(data),
        14 => Media::Status(data),
        _ => return,
    };
    let _ = send.try_send(message);
}

pub fn verify(display: u32, x: f64, y: f64) -> Result<bool> {
    Ok(unsafe { (bridge()?.point)(display, x, y) != 0 })
}

#[cfg(test)]
mod tests {
    #[test]
    fn loads_capture_bridge() {
        assert!(super::bridge().is_ok());
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct TeamsSurface {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub front: bool,
}

thread_local! {
    static TEAMS_SURFACE: std::cell::Cell<Option<TeamsSurface>> = const { std::cell::Cell::new(None) };
}

extern "C" fn teams_surface_callback(_: u64, kind: i32, input: *const c_char) {
    if kind != 15 || input.is_null() {
        return;
    }
    let bytes = unsafe { CStr::from_ptr(input) }.to_bytes();
    TEAMS_SURFACE.set(serde_json::from_slice(bytes).ok());
}

pub fn teams_surface() -> Result<Option<TeamsSurface>> {
    TEAMS_SURFACE.set(None);
    unsafe { (bridge()?.teams)(teams_surface_callback) };
    Ok(TEAMS_SURFACE.take())
}

pub fn verify_teams_point(window: u32, x: f64, y: f64) -> Result<bool> {
    // Also protects against clicking another app placed above Teams after scanning.
    crate::native::verify(window, x, y)
}
