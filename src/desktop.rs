use crate::agent::{Action, App};
use anyhow::{Context, Result, bail};
use core_foundation::{
    array::CFArray,
    base::{CFType, CFTypeRef, TCFType},
    string::{CFString, CFStringRef},
};
use std::{
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementPerformAction(element: CFTypeRef, action: CFStringRef) -> i32;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

/// Registers the current signature with TCC and shows the macOS prompt if needed.
pub fn request_screen_capture() -> bool {
    unsafe { CGRequestScreenCaptureAccess() }
}

/// Permission snapshot for the current process (run via `open` so TCC sees the app).
pub fn doctor() -> serde_json::Value {
    unsafe {
        serde_json::json!({
            "accessibility": AXIsProcessTrusted(),
            "post_events": CGPreflightPostEventAccess(),
            "listen_events": CGPreflightListenEventAccess(),
            "screen_recording": CGPreflightScreenCaptureAccess(),
            "executable": std::env::current_exe().ok(),
        })
    }
}

pub fn trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

pub fn execute(action: &Action, interactive: bool, cancel: &AtomicBool) -> Result<String> {
    match action {
        Action::Open { app } => {
            launch_app(*app, interactive)?;
            Ok(format!("Asked macOS to open {}.", app.name()))
        }
        Action::TeamsCalendar => open_teams_calendar(cancel),
        Action::NextTeamsMeeting => crate::meetings::next_teams_meeting(cancel),
        Action::Mouse {
            operation,
            label,
            app,
        } => crate::mouse::act(*operation, label, *app, cancel),
        Action::Scroll { direction } => crate::mouse::scroll(*direction, cancel),
        Action::Reply { text } => Ok(text.clone()),
    }
}

pub fn launch_foreground(app: App) -> Result<()> {
    launch_app(app, true)
}

fn launch(app: App) -> Result<()> {
    launch_app(app, false)
}

fn launch_app(app: App, foreground: bool) -> Result<()> {
    let mut command = Command::new("/usr/bin/open");
    if !foreground {
        command.arg("-g");
    }
    let output = command
        .args(["-b", app.bundle()])
        .output()
        .context("Couldn't call Launch Services")?;
    if !output.status.success() {
        bail!(
            "macOS couldn't open {}. Check that the app is installed.",
            app.name()
        );
    }
    Ok(())
}

/// Opens any installed app by its display name (`open -a`) and brings it forward.
pub fn open_named(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 || name.contains(['/', '\0']) {
        bail!("Couldn't recognize the app to open.");
    }
    let output = Command::new("/usr/bin/open")
        .args(["-a", name])
        .output()
        .context("Couldn't call Launch Services")?;
    if !output.status.success() {
        bail!("macOS couldn't find the app “{name}”. Check the installed app name.");
    }
    Ok(format!("Opened {name}."))
}

fn teams_pid() -> Option<i32> {
    let output = Command::new("/usr/bin/pgrep")
        .args(["-x", "MSTeams"])
        .output()
        .ok()?;
    std::str::from_utf8(&output.stdout)
        .ok()?
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

fn open_teams_calendar(cancel: &AtomicBool) -> Result<String> {
    launch(App::Teams)?;
    if !trusted() {
        bail!(
            "Opened Teams. To open Calendar automatically, grant Accessibility to Skydeck in System Settings → Privacy & Security, then try again."
        );
    }

    let deadline = Instant::now() + Duration::from_secs(4);
    let pid = loop {
        if cancel.load(Ordering::Acquire) {
            bail!("Stopped at the Teams-opening step.");
        }
        if let Some(pid) = teams_pid() {
            break pid;
        }
        if Instant::now() >= deadline {
            bail!("Teams is starting. Wait for the window to appear, then try again.");
        }
        std::thread::sleep(Duration::from_millis(180));
    };
    let raw = unsafe { AXUIElementCreateApplication(pid) };
    if raw.is_null() {
        bail!("Couldn't access the Teams interface.");
    }
    let app = unsafe { CFType::wrap_under_create_rule(raw) };
    unsafe { AXUIElementSetMessagingTimeout(app.as_CFTypeRef(), 0.25) };

    let windows = CFString::new("AXWindows");
    let children = CFString::new("AXChildren");
    let role = CFString::new("AXRole");
    let label_keys = [
        CFString::new("AXTitle"),
        CFString::new("AXDescription"),
        CFString::new("AXHelp"),
    ];
    let mut stack: Vec<(CFType, u8)> = elements(&app, &windows)
        .into_iter()
        .map(|window| (window, 0))
        .collect();
    let press = CFString::new("AXPress");
    for _ in 0..380 {
        if cancel.load(Ordering::Acquire) {
            bail!("Stopped before clicking the Calendar tab.");
        }
        if Instant::now() >= deadline {
            break;
        }
        let Some((element, depth)) = stack.pop() else {
            break;
        };
        let control_role = attribute(&element, &role)
            .and_then(|value| value.downcast::<CFString>())
            .map(|value| value.to_string());
        if matches!(
            control_role.as_deref(),
            Some("AXButton" | "AXRadioButton" | "AXLink" | "AXTab")
        ) && label_keys.iter().any(|key| {
            attribute(&element, key)
                .and_then(|value| value.downcast::<CFString>())
                .is_some_and(|value| calendar_label(&value.to_string()))
        }) {
            if cancel.load(Ordering::Acquire) {
                bail!("Stopped before clicking the Calendar tab.");
            }
            let result = unsafe {
                AXUIElementPerformAction(element.as_CFTypeRef(), press.as_concrete_TypeRef())
            };
            if result == 0 {
                return Ok(
                    "Teams received the open-Calendar action. You can view the calendar in Teams."
                        .into(),
                );
            }
        }
        if depth < 10 {
            stack.extend(
                elements(&element, &children)
                    .into_iter()
                    .rev()
                    .map(|child| (child, depth + 1)),
            );
        }
    }
    bail!(
        "Opened Teams, but couldn't find a Calendar button clickable via Accessibility. Open the Calendar tab directly in Teams."
    );
}

fn calendar_label(value: &str) -> bool {
    matches!(value.trim().to_lowercase().as_str(), "calendar" | "lịch")
}

fn attribute(element: &CFType, key: &CFString) -> Option<CFType> {
    let mut result = std::ptr::null();
    let code = unsafe {
        AXUIElementCopyAttributeValue(
            element.as_CFTypeRef(),
            key.as_concrete_TypeRef(),
            &mut result,
        )
    };
    (code == 0 && !result.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(result) })
}

fn elements(element: &CFType, key: &CFString) -> Vec<CFType> {
    attribute(element, key)
        .and_then(|value| value.downcast::<CFArray>())
        .map(|array| {
            (0..array.len().min(60))
                .filter_map(|index| array.get(index))
                .map(|entry| unsafe { CFType::wrap_under_get_rule(*entry) })
                .collect()
        })
        .unwrap_or_default()
}
