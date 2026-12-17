//! Keyboard output for Live actions: literal Unicode text (Vietnamese included) and
//! named keys / shortcuts such as `cmd+space`, `return`, `shift+tab`.

use crate::desktop;
use anyhow::{Context, Result, bail};
use core_graphics::{
    event::{CGEvent, CGEventFlags, CGEventTapLocation},
    event_source::{CGEventSource, CGEventSourceStateID},
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const MAX_TEXT: usize = 600;

fn source() -> Result<CGEventSource> {
    CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
        .ok()
        .context("macOS couldn't create the keyboard event.")
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        bail!("Stopped before typing.");
    }
    Ok(())
}

/// Types `text` into whatever has keyboard focus, independent of keyboard layout.
pub fn type_text(text: &str, cancel: &AtomicBool) -> Result<String> {
    if !desktop::trusted() {
        bail!("Grant Accessibility permission to Skydeck to type.");
    }
    let text = text.replace("\r\n", "\n");
    let count = text.chars().count();
    if count == 0 {
        bail!("No text to type.");
    }
    if count > MAX_TEXT {
        bail!("The text to type is too long (max {MAX_TEXT} characters).");
    }
    if crate::native::text_needs_paste() {
        check(cancel)?;
        crate::native::paste_text(&text)?;
        return Ok(format!(
            "Entered {count} characters (pasted via the clipboard because a Vietnamese input method is active)."
        ));
    }
    let source = source()?;
    for line in text.split_inclusive('\n') {
        let (body, newline) = match line.strip_suffix('\n') {
            Some(body) => (body, true),
            None => (line, false),
        };
        // One character per event: many apps (Calculator, AppKit fields) only read the
        // first character of a multi-character Unicode keyboard event.
        for character in body.chars() {
            check(cancel)?;
            let mut units = [0u16; 2];
            let units = character.encode_utf16(&mut units);
            for down in [true, false] {
                let event = CGEvent::new_keyboard_event(source.clone(), 0, down)
                    .ok()
                    .context("macOS couldn't create the keyboard event.")?;
                event.set_string_from_utf16_unchecked(units);
                event.post(CGEventTapLocation::HID);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if newline {
            tap(&source, KEY_RETURN, CGEventFlags::CGEventFlagNull)?;
        }
    }
    Ok(format!("Typed {count} characters."))
}

const KEY_RETURN: u16 = 0x24;

/// Presses one key or shortcut, e.g. `cmd+space`, `cmd+shift+4`, `escape`, `down`.
pub fn press(combo: &str, cancel: &AtomicBool) -> Result<String> {
    if !desktop::trusted() {
        bail!("Grant Accessibility permission to Skydeck to press keys.");
    }
    let (key, flags) = parse(combo)?;
    check(cancel)?;
    tap(&source()?, key, flags)?;
    Ok(format!("Pressed {}.", combo.trim()))
}

fn tap(source: &CGEventSource, key: u16, flags: CGEventFlags) -> Result<()> {
    for down in [true, false] {
        let event = CGEvent::new_keyboard_event(source.clone(), key, down)
            .ok()
            .context("macOS couldn't create the keyboard event.")?;
        event.set_flags(flags | crate::mouse::held_flags());
        event.post(CGEventTapLocation::HID);
    }
    std::thread::sleep(Duration::from_millis(12));
    Ok(())
}

pub fn parse(combo: &str) -> Result<(u16, CGEventFlags)> {
    let lowered = combo.trim().to_lowercase();
    let parts: Vec<&str> = lowered
        .split(['+', '-', ' '])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let Some((key, modifiers)) = parts.split_last() else {
        bail!("Missing key name.");
    };
    let mut flags = CGEventFlags::CGEventFlagNull;
    for modifier in modifiers {
        flags |= match *modifier {
            "cmd" | "command" | "⌘" | "meta" | "super" => CGEventFlags::CGEventFlagCommand,
            "shift" | "⇧" => CGEventFlags::CGEventFlagShift,
            "alt" | "option" | "opt" | "⌥" => CGEventFlags::CGEventFlagAlternate,
            "ctrl" | "control" | "⌃" => CGEventFlags::CGEventFlagControl,
            "fn" => CGEventFlags::CGEventFlagSecondaryFn,
            other => bail!("Unrecognized modifier key “{other}”."),
        };
    }
    let code = keycode(key).with_context(|| format!("Unrecognized key “{key}”."))?;
    Ok((code, flags))
}

/// Keys for `hold`: modifiers alone (`shift`, `cmd+alt`) or a combo ending in a key.
/// Returns (keycode, flag contributed) in press order.
pub fn parse_hold(combo: &str) -> Result<Vec<(u16, CGEventFlags)>> {
    let lowered = combo.trim().to_lowercase();
    let mut keys = Vec::new();
    for part in lowered
        .split(['+', ' '])
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        let modifier = match part {
            "cmd" | "command" | "⌘" | "meta" | "super" => {
                Some((0x37, CGEventFlags::CGEventFlagCommand))
            }
            "shift" | "⇧" => Some((0x38, CGEventFlags::CGEventFlagShift)),
            "alt" | "option" | "opt" | "⌥" => Some((0x3A, CGEventFlags::CGEventFlagAlternate)),
            "ctrl" | "control" | "⌃" => Some((0x3B, CGEventFlags::CGEventFlagControl)),
            "fn" => Some((0x3F, CGEventFlags::CGEventFlagSecondaryFn)),
            _ => None,
        };
        keys.push(match modifier {
            Some(found) => found,
            None => (
                keycode(part).with_context(|| format!("Unrecognized key “{part}”."))?,
                CGEventFlags::CGEventFlagNull,
            ),
        });
    }
    if keys.is_empty() {
        bail!("Missing the name of the key to hold.");
    }
    Ok(keys)
}

fn keycode(name: &str) -> Option<u16> {
    let named = match name {
        "return" | "enter" => 0x24,
        "tab" => 0x30,
        "space" | "spacebar" => 0x31,
        "delete" | "backspace" => 0x33,
        "escape" | "esc" => 0x35,
        "forwarddelete" | "del" => 0x75,
        "home" => 0x73,
        "end" => 0x77,
        "pageup" => 0x74,
        "pagedown" => 0x79,
        "left" => 0x7B,
        "right" => 0x7C,
        "down" => 0x7D,
        "up" => 0x7E,
        "f1" => 0x7A,
        "f2" => 0x78,
        "f3" => 0x63,
        "f4" => 0x76,
        "f5" => 0x60,
        "f6" => 0x61,
        "f7" => 0x62,
        "f8" => 0x64,
        "f9" => 0x65,
        "f10" => 0x6D,
        "f11" => 0x67,
        "f12" => 0x6F,
        "," | "comma" => 0x2B,
        "." | "period" => 0x2F,
        "/" | "slash" => 0x2C,
        ";" | "semicolon" => 0x29,
        "'" | "quote" => 0x27,
        "[" => 0x21,
        "]" => 0x1E,
        "=" | "equal" => 0x18,
        "minus" => 0x1B,
        "`" | "grave" => 0x32,
        "\\" | "backslash" => 0x2A,
        _ => return letter_or_digit(name),
    };
    Some(named)
}

/// ANSI layout key codes for letters and digits.
fn letter_or_digit(name: &str) -> Option<u16> {
    let mut chars = name.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let code = match c {
        'a' => 0x00,
        's' => 0x01,
        'd' => 0x02,
        'f' => 0x03,
        'h' => 0x04,
        'g' => 0x05,
        'z' => 0x06,
        'x' => 0x07,
        'c' => 0x08,
        'v' => 0x09,
        'b' => 0x0B,
        'q' => 0x0C,
        'w' => 0x0D,
        'e' => 0x0E,
        'r' => 0x0F,
        'y' => 0x10,
        't' => 0x11,
        '1' => 0x12,
        '2' => 0x13,
        '3' => 0x14,
        '4' => 0x15,
        '6' => 0x16,
        '5' => 0x17,
        '9' => 0x19,
        '7' => 0x1A,
        '8' => 0x1C,
        '0' => 0x1D,
        'o' => 0x1F,
        'u' => 0x20,
        'i' => 0x22,
        'p' => 0x23,
        'l' => 0x25,
        'j' => 0x26,
        'k' => 0x28,
        'n' => 0x2D,
        'm' => 0x2E,
        _ => return None,
    };
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::parse;
    use core_graphics::event::CGEventFlags;

    #[test]
    fn parses_shortcuts() {
        let (key, flags) = parse("cmd+space").unwrap();
        assert_eq!(key, 0x31);
        assert!(flags.contains(CGEventFlags::CGEventFlagCommand));
        let (key, flags) = parse("Cmd+Shift+4").unwrap();
        assert_eq!(key, 0x15);
        assert!(flags.contains(CGEventFlags::CGEventFlagShift));
        assert_eq!(parse("return").unwrap().0, 0x24);
        assert!(parse("cmd+banana").is_err());
        assert!(parse("hyper+a").is_err());
    }
}
