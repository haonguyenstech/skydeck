use crate::{
    agent::{App, normalize},
    desktop,
    native::{self, Label},
};
use anyhow::{Context, Result, bail};
use core_graphics::event::CGEventFlags;
use core_graphics::{
    display::CGDisplay,
    event::{CGEvent, CGEventTapLocation, CGEventType, CGMouseButton, EventField, ScrollEventUnit},
    event_source::{CGEventSource, CGEventSourceStateID},
    geometry::CGPoint,
};
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MouseOperation {
    Click,
    Move,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScrollDirection {
    Up,
    Down,
}

pub fn act(
    operation: MouseOperation,
    label: &str,
    app: Option<App>,
    cancel: &AtomicBool,
) -> Result<String> {
    if !desktop::trusted() {
        bail!("Grant Accessibility to Skydeck under Permissions to allow mouse control.");
    }
    if label.trim().is_empty() || label.chars().count() > 80 {
        bail!("Say the exact name of the button to act on.");
    }
    if let Some(app) = app {
        desktop::launch_foreground(app)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !native::front_matches(app.bundle())? {
            check_cancel(cancel)?;
            if Instant::now() >= deadline {
                bail!(
                    "Can't see a {} window at the front of the screen.",
                    app.name()
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let window = native::front_window()?;
    let reading = native::scan(window, cancel)?;
    if reading.window != window {
        bail!("The window changed. Say the action again.");
    }
    let (x, y) = resolve(&reading.labels, label)?;
    check_cancel(cancel)?;
    if !native::verify(window, x, y)? {
        bail!(
            "The position of “{label}” changed or is covered. Bring the button into view and try again."
        );
    }
    let point = CGPoint::new(x, y);
    let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
        .map_err(|_| anyhow::anyhow!("macOS couldn't create the mouse event."))?;
    let move_event = make_event(source.clone(), CGEventType::MouseMoved, point)?;
    let click_events = match operation {
        MouseOperation::Click => Some((
            make_event(source.clone(), CGEventType::LeftMouseDown, point)?,
            make_event(source, CGEventType::LeftMouseUp, point)?,
        )),
        MouseOperation::Move => None,
    };
    check_cancel(cancel)?;
    fly_agent_cursor(x, y, label, cancel)?;
    CGDisplay::warp_mouse_cursor_position(point)
        .map_err(|code| anyhow::anyhow!("macOS couldn't move the mouse ({code})."))?;
    move_event.post(CGEventTapLocation::HID);
    if let Some((down, up)) = click_events {
        check_cancel(cancel)?;
        if !native::verify(window, x, y)? {
            bail!("The window changed after the mouse moved.");
        }
        down.post(CGEventTapLocation::HID);
        up.post(CGEventTapLocation::HID);
        native::ui_pointer(x, y, 1, label);
    }
    Ok(match operation {
        MouseOperation::Click => format!("Moved the mouse to “{label}” and clicked."),
        MouseOperation::Move => format!("Moved the mouse to “{label}”."),
    })
}

pub fn scroll(direction: ScrollDirection, cancel: &AtomicBool) -> Result<String> {
    if !desktop::trusted() {
        bail!("Grant Accessibility to Skydeck under Permissions to allow scrolling.");
    }
    let window = native::front_window()?;
    let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
        .map_err(|_| anyhow::anyhow!("macOS couldn't create the mouse event."))?;
    let cursor = CGEvent::new(source.clone())
        .map_err(|_| anyhow::anyhow!("Couldn't read the mouse position."))?
        .location();
    if !native::verify(window, cursor.x, cursor.y)? {
        bail!("Move the mouse over the window to scroll before giving the command.");
    }
    let pixels = match direction {
        ScrollDirection::Up => 400,
        ScrollDirection::Down => -400,
    };
    let wheel = CGEvent::new_scroll_event(source, ScrollEventUnit::PIXEL, 1, pixels, 0, 0)
        .map_err(|_| anyhow::anyhow!("macOS couldn't create the scroll event."))?;
    check_cancel(cancel)?;
    wheel.post(CGEventTapLocation::HID);
    Ok("Scrolled the window at the mouse position.".into())
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        bail!("Stopped before the mouse action.");
    }
    Ok(())
}

fn make_event(source: CGEventSource, kind: CGEventType, point: CGPoint) -> Result<CGEvent> {
    CGEvent::new_mouse_event(source, kind, point, CGMouseButton::Left)
        .ok()
        .context("macOS couldn't create the mouse event.")
}

/// Snaps a model-estimated point to the OCR text matching `target` in the focused
/// window. Exact text matches win; the candidate nearest the model's point is used.
/// Returns None when nothing matches (icons, unreadable text) so the caller keeps the
/// model's point.
pub fn snap(labels: &[Label], target: &str, near: (f64, f64)) -> Option<(f64, f64)> {
    let target = normalize(target);
    let target = target.trim();
    if target.is_empty() || target.chars().count() > 60 {
        return None;
    }
    let mut best: Option<(u8, f64, (f64, f64))> = None;
    for label in labels {
        let name = normalize(&label.text);
        let name = name.trim();
        let rank = if name == target {
            0
        } else if target.chars().count() >= 3
            && (name.contains(target) || (name.chars().count() >= 3 && target.contains(name)))
        {
            1
        } else {
            continue;
        };
        let point = (label.x + label.width / 2.0, label.y + label.height / 2.0);
        if !point.0.is_finite() || !point.1.is_finite() {
            continue;
        }
        let distance = (point.0 - near.0).hypot(point.1 - near.1);
        if best.is_none_or(|(r, d, _)| (rank, distance) < (r, d)) {
            best = Some((rank, distance, point));
        }
    }
    best.map(|(_, _, point)| point)
}

pub fn resolve(labels: &[Label], target: &str) -> Result<(f64, f64)> {
    let target = normalize(target);
    let names: &[&str] = match target.as_str() {
        "calendar" | "lich" => &["calendar", "lich"],
        _ => &[target.as_str()],
    };
    let mut points = Vec::new();
    for label in labels {
        let name = normalize(&label.text);
        if !names.contains(&name.as_str()) {
            continue;
        }
        let point = (label.x + label.width / 2.0, label.y + label.height / 2.0);
        if point.0.is_finite()
            && point.1.is_finite()
            && !points.iter().any(|&(x, y): &(f64, f64)| {
                (x - point.0).abs() < 12.0 && (y - point.1).abs() < 12.0
            })
        {
            points.push(point);
        }
    }
    match points.as_slice() {
        [point] => Ok(*point),
        [] => bail!("Can't find the label “{target}” in the open window."),
        _ => bail!("Found multiple positions for “{target}”. Use a more distinctive button name."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(text: &str, x: f64, y: f64) -> Label {
        Label {
            text: text.into(),
            x,
            y,
            width: 40.0,
            height: 12.0,
        }
    }

    #[test]
    fn quartz_builds_mouse_events_at_the_ocr_target() {
        let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState).unwrap();
        let point = CGPoint::new(169.0, 131.5);
        for kind in [
            CGEventType::MouseMoved,
            CGEventType::LeftMouseDown,
            CGEventType::LeftMouseUp,
        ] {
            let event = make_event(source.clone(), kind, point).unwrap();
            assert_eq!(event.location().x, point.x);
            assert_eq!(event.location().y, point.y);
            assert_eq!(event.get_type() as u32, kind as u32);
        }
    }

    #[test]
    fn resolves_exact_localized_label_and_preserves_coordinates() {
        let labels = [label("Lịch", -300.0, 100.0), label("Lịch sử", 100.0, 100.0)];
        assert_eq!(resolve(&labels, "Calendar").unwrap(), (-280.0, 106.0));
        assert!(resolve(&labels, "Teams").is_err());
    }

    #[test]
    fn snaps_to_nearest_matching_label() {
        let labels = [
            label("7", 30.0, 400.0),
            label("7", 900.0, 900.0),
            label("8", 90.0, 400.0),
            label("Calendar", 10.0, 100.0),
        ];
        assert_eq!(snap(&labels, "7", (100.0, 380.0)), Some((50.0, 406.0)));
        assert_eq!(
            snap(&labels, "nút calendar", (0.0, 0.0)),
            Some((30.0, 106.0))
        );
        assert_eq!(snap(&labels, "Gửi", (0.0, 0.0)), None);
    }

    #[test]
    fn refuses_to_guess_between_two_identical_buttons() {
        let labels = [
            label("Calendar", 10.0, 100.0),
            label("Calendar", 400.0, 100.0),
        ];
        assert!(resolve(&labels, "Calendar").is_err());
    }

    #[test]
    fn deduplicates_ocr_labels_with_same_target() {
        let labels = [
            label("Calendar", 10.0, 100.0),
            label("Calendar", 12.0, 101.0),
        ];
        assert_eq!(resolve(&labels, "Calendar").unwrap(), (30.0, 106.0));
    }
}

/// Mouse buttons the Live model can use (Skydive's `click [left|right|middle]`).
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

impl Button {
    fn cg(self) -> CGMouseButton {
        match self {
            Self::Left => CGMouseButton::Left,
            Self::Right => CGMouseButton::Right,
            Self::Middle => CGMouseButton::Center,
        }
    }

    fn kinds(self) -> (CGEventType, CGEventType, CGEventType) {
        match self {
            Self::Left => (
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseUp,
                CGEventType::LeftMouseDragged,
            ),
            Self::Right => (
                CGEventType::RightMouseDown,
                CGEventType::RightMouseUp,
                CGEventType::RightMouseDragged,
            ),
            Self::Middle => (
                CGEventType::OtherMouseDown,
                CGEventType::OtherMouseUp,
                CGEventType::OtherMouseDragged,
            ),
        }
    }
}

/// What is physically held down on behalf of the model. Holds survive between tool
/// calls (a drag or a shift-click spans several steps) until `release_all`.
#[derive(Default)]
struct Held {
    button: Option<Button>,
    keys: Vec<u16>,
    flags: u64,
}

static HELD: Mutex<Held> = Mutex::new(Held {
    button: None,
    keys: Vec::new(),
    flags: 0,
});

fn held() -> std::sync::MutexGuard<'static, Held> {
    HELD.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Modifier flags currently held by the model; applied to every synthetic event.
pub fn held_flags() -> CGEventFlags {
    CGEventFlags::from_bits_truncate(held().flags)
}

pub fn held_button() -> Option<Button> {
    held().button
}

fn source() -> Result<CGEventSource> {
    CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
        .map_err(|_| anyhow::anyhow!("macOS couldn't create the mouse event."))
}

fn pointer() -> Result<CGPoint> {
    Ok(CGEvent::new(source()?)
        .map_err(|_| anyhow::anyhow!("Couldn't read the mouse position."))?
        .location())
}

fn post_mouse(kind: CGEventType, point: CGPoint, button: Button, clicks: i64) -> Result<()> {
    let event = CGEvent::new_mouse_event(source()?, kind, point, button.cg())
        .ok()
        .context("macOS couldn't create the mouse event.")?;
    if clicks > 0 {
        event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, clicks);
    }
    event.set_flags(held_flags());
    event.post(CGEventTapLocation::HID);
    Ok(())
}

/// Moves the real pointer along a smooth path so apps see a hover (mouseenter, menus,
/// tooltips) or, with a button held, a real drag with intermediate positions.
fn glide(to: CGPoint, duration: Duration, cancel: &AtomicBool) -> Result<()> {
    let from = pointer()?;
    let distance = (to.x - from.x).hypot(to.y - from.y);
    let steps = ((distance / 18.0).ceil() as u32).clamp(4, 40);
    let pause = duration / steps;
    let dragging = held_button();
    for step in 1..=steps {
        check_cancel(cancel)?;
        let t = f64::from(step) / f64::from(steps);
        let eased = t * t * (3.0 - 2.0 * t);
        let point = CGPoint::new(
            from.x + (to.x - from.x) * eased,
            from.y + (to.y - from.y) * eased,
        );
        match dragging {
            Some(button) => post_mouse(button.kinds().2, point, button, 0)?,
            None => post_mouse(CGEventType::MouseMoved, point, Button::Left, 0)?,
        }
        std::thread::sleep(pause);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub enum ScreenAction {
    Click {
        button: Button,
        count: u8,
    },
    Move,
    /// Pixels; positive `dy` scrolls content up (Skydive convention), positive `dx` right.
    Scroll {
        dy: i32,
        dx: i32,
    },
    /// Press and keep holding a button (start of a drag, resize, selection).
    Press(Button),
    /// Press here, drag to `to`, release there.
    Drag {
        button: Button,
        to: (f64, f64),
    },
}

pub fn screen_action(
    action: ScreenAction,
    display: crate::capture::Display,
    x: f64,
    y: f64,
    label: &str,
    cancel: &AtomicBool,
) -> Result<()> {
    check_cancel(cancel)?;
    if !desktop::trusted() {
        bail!("Grant Accessibility permission to Skydeck to control the mouse.");
    }
    if !crate::capture::verify(display.id, x, y)? {
        bail!("The target point is outside the shared screen or under the Skydeck bar.");
    }
    let point = CGPoint::new(x, y);
    // While a button is held the cursor must travel (a warp would drop the drag).
    let carrying = held_button().is_some();
    let flight = native::ui_pointer(x, y, if carrying { 6 } else { 0 }, label).min(1100);
    if carrying {
        glide(point, Duration::from_millis(flight.max(250)), cancel)?;
    } else {
        wait_flight(flight, cancel)?;
        if !crate::capture::verify(display.id, x, y)? {
            bail!("The target point was covered while the mouse was moving.");
        }
        // Jump next to the target (crossing the screen could pop the Dock or trigger
        // other hovers on the way), then glide the last stretch so hover handlers fire.
        let near = CGPoint::new(x - 28.0, y - 18.0);
        CGDisplay::warp_mouse_cursor_position(near)
            .map_err(|code| anyhow::anyhow!("macOS couldn't move the mouse ({code})."))?;
        glide(point, Duration::from_millis(70), cancel)?;
    }
    match action {
        ScreenAction::Move => {}
        ScreenAction::Click { button, count } => {
            if held_button().is_some() {
                bail!("Mouse button is held; use release before clicking.");
            }
            let (down, up, _) = button.kinds();
            for click in 1..=i64::from(count.clamp(1, 3)) {
                check_cancel(cancel)?;
                post_mouse(down, point, button, click)?;
                post_mouse(up, point, button, click)?;
                if click < i64::from(count) {
                    std::thread::sleep(Duration::from_millis(70));
                }
            }
            native::ui_pointer(x, y, 1, label);
        }
        ScreenAction::Scroll { dy, dx } => {
            native::ui_pointer(x, y, if dy >= 0 { 2 } else { 3 }, label);
            scroll_by(dy, dx, cancel)?;
        }
        ScreenAction::Press(button) => {
            press_button(button, point)?;
            native::ui_pointer(x, y, 4, label);
        }
        ScreenAction::Drag { button, to } => {
            if !crate::capture::verify(display.id, to.0, to.1)? {
                bail!("The drop point is outside the shared screen.");
            }
            press_button(button, point)?;
            native::ui_pointer(x, y, 4, label);
            std::thread::sleep(Duration::from_millis(90));
            let travel = native::ui_pointer(to.0, to.1, 6, label).clamp(350, 1100);
            let moved = glide(
                CGPoint::new(to.0, to.1),
                Duration::from_millis(travel),
                cancel,
            );
            std::thread::sleep(Duration::from_millis(60));
            release_button()?;
            native::ui_pointer(to.0, to.1, 5, "");
            moved?;
        }
    }
    Ok(())
}

fn press_button(button: Button, point: CGPoint) -> Result<()> {
    if held().button.is_some() {
        bail!("A mouse button is held; use release first.");
    }
    post_mouse(button.kinds().0, point, button, 1)?;
    held().button = Some(button);
    Ok(())
}

/// Releases only the held mouse button (Skydive keeps modifiers until `release`).
pub fn release_mouse() -> Result<bool> {
    let released = release_button()?;
    if released && let Ok(point) = pointer() {
        native::ui_pointer(point.x, point.y, 5, "");
    }
    Ok(released)
}

fn release_button() -> Result<bool> {
    let Some(button) = held().button.take() else {
        return Ok(false);
    };
    post_mouse(button.kinds().1, pointer()?, button, 1)?;
    Ok(true)
}

/// Scrolls at the current pointer in a few small steps so apps animate it smoothly.
pub fn scroll_by(dy: i32, dx: i32, cancel: &AtomicBool) -> Result<()> {
    let dy = dy.clamp(-6000, 6000);
    let dx = dx.clamp(-6000, 6000);
    if dy == 0 && dx == 0 {
        bail!("Scroll amount must be non-zero.");
    }
    let steps = ((dy.abs().max(dx.abs()) / 60) as u32).clamp(3, 12) as i32;
    let source = source()?;
    let (mut sent_y, mut sent_x) = (0, 0);
    for step in 1..=steps {
        check_cancel(cancel)?;
        let y = dy * step / steps - sent_y;
        let x = dx * step / steps - sent_x;
        sent_y += y;
        sent_x += x;
        let event = CGEvent::new_scroll_event(source.clone(), ScrollEventUnit::PIXEL, 2, y, x, 0)
            .map_err(|_| anyhow::anyhow!("macOS couldn't create the scroll event."))?;
        event.set_flags(held_flags());
        event.post(CGEventTapLocation::HID);
        std::thread::sleep(Duration::from_millis(14));
    }
    Ok(())
}

/// Holds keys/modifiers (e.g. `shift`, `cmd`, `alt+shift`, `a`) until `release_all`.
pub fn hold_keys(combo: &str) -> Result<String> {
    if !desktop::trusted() {
        bail!("Grant Accessibility permission to Skydeck to hold keys.");
    }
    let parts = crate::keyboard::parse_hold(combo)?;
    let source = source()?;
    let mut state = held();
    for (code, flag) in parts {
        if state.keys.contains(&code) {
            continue;
        }
        state.flags |= flag.bits();
        let event = CGEvent::new_keyboard_event(source.clone(), code, true)
            .ok()
            .context("macOS couldn't create the keyboard event.")?;
        event.set_flags(CGEventFlags::from_bits_truncate(state.flags));
        event.post(CGEventTapLocation::HID);
        state.keys.push(code);
    }
    Ok(format!("Holding {}.", combo.trim()))
}

/// Lets go of every key, modifier and mouse button held for the model.
pub fn release_all() -> Result<String> {
    let mouse = release_button().unwrap_or(false);
    if mouse && let Ok(point) = pointer() {
        native::ui_pointer(point.x, point.y, 5, "");
    }
    let mut state = held();
    let keys = std::mem::take(&mut state.keys);
    state.flags = 0;
    drop(state);
    if let Ok(source) = source() {
        for code in keys.iter().rev() {
            if let Ok(event) = CGEvent::new_keyboard_event(source.clone(), *code, false) {
                event.post(CGEventTapLocation::HID);
            }
        }
    }
    Ok(if mouse || !keys.is_empty() {
        "Released all keys and mouse buttons.".into()
    } else {
        "Nothing is being held.".into()
    })
}

/// Lets the glass shell fly its agent cursor to the target before the real pointer
/// jumps there. Without the shell (CLI, tests) this returns immediately.
fn fly_agent_cursor(x: f64, y: f64, label: &str, cancel: &AtomicBool) -> Result<()> {
    wait_flight(native::ui_pointer(x, y, 0, label).min(700), cancel)
}

fn wait_flight(flight: u64, cancel: &AtomicBool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_millis(flight);
    while Instant::now() < deadline {
        check_cancel(cancel)?;
        std::thread::sleep(Duration::from_millis(15).min(deadline - Instant::now()));
    }
    Ok(())
}
