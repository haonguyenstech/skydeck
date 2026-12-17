<p align="center">
  <img src="docs/logo.png" width="128" alt="Skydeck logo">
</p>

<h1 align="center">Skydeck</h1>

<p align="center">
  <strong>A voice-driven copilot for your Mac.</strong><br>
  Say what you want done. Skydeck watches the screen and does it for you.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-14%2B-black?logo=apple" alt="macOS 14+">
  <img src="https://img.shields.io/badge/Rust-2024-orange?logo=rust" alt="Rust 2024">
  <img src="https://img.shields.io/badge/SwiftUI-native-F05138?logo=swift&logoColor=white" alt="SwiftUI">
  <img src="https://img.shields.io/badge/version-0.5.0-blue" alt="Version 0.5.0">
</p>

<p align="center">
  <img src="docs/composer.png" width="560" alt="Skydeck command bar">
</p>

## About

Skydeck is a desktop agent for macOS. Press **⌥Space**, say something like *"open Teams, go to the calendar and find the weekly meeting"*, and it shares your screen and microphone with a realtime AI model (**OpenAI Realtime** or **Gemini Live**). The model answers with actions, and Skydeck runs them for real: it opens apps, clicks, types, scrolls, drags, holds keys, and draws notes on screen to point things out.

The idea comes from OpenAI's **Skydive**. Skydeck uses the same kind of action set (move, click, drag, scroll, hold, release, confirm, on-screen ink), but runs on public realtime APIs with your own keys. It adds safety rails such as snapping clicks to real controls through the Accessibility API and a confirm countdown before sending, deleting or buying.

Under the hood:

- **Rust core:** session logic, input synthesis, safety rules.
- **Native SwiftUI shell:** the Liquid Glass command bar, an animated orb, an agent cursor that flies to each click, a glowing screen edge while it works, and a full Settings window.
- **Swift bridge:** ScreenCaptureKit for the screen, AVAudioEngine for the microphone, Accessibility and Vision for finding controls, and the Keychain for API keys.

Skydeck understands both English and Vietnamese commands, and also handles Vietnamese typing correctly.

<p align="center">
  <img src="docs/settings.png" width="720" alt="Skydeck Settings window">
</p>

---

## Contents

- [About](#about)
- [Features](#features)
- [Quick start](#quick-start)
- [Keys and permissions](#keys-and-permissions)
- [Usage](#usage)
- [Actions](#actions)
- [Architecture](#architecture)
- [Security and data](#security-and-data)
- [Performance and cost](#performance-and-cost)
- [Troubleshooting](#troubleshooting)
- [Development](#development)
- [Known limitations](#known-limitations)
- [License](#license)

## Features

| | |
|---|---|
| 🎙️ **Live** | Speak naturally, in English or Vietnamese. The model listens and watches the screen, then acts. |
| 🖱️ **Full input control** | Click (left, right, middle; single, double, triple), hover, vertical and horizontal scroll, drag and drop, window resize, held keys, shortcuts, Unicode typing with Vietnamese diacritics, and system actions such as Spotlight and Mission Control. |
| 🎯 **Accurate clicks** | Model coordinates snap to the named control via Accessibility, then OCR (Vision). |
| ✋ **Confirm before it matters** | Before sending, deleting or buying, Skydeck shows a countdown: **Tab** acts now, **Esc** cancels. |
| ✏️ **On-screen ink** | The model can circle, underline, or leave a note to point things out. |
| 🪟 **Glass interface** | A floating command bar, an orb that reacts to your voice, an agent cursor that flies to each click, and a glowing screen edge while it works. |
| ⚙️ **Settings window** | A readiness checklist, plus engine choice, API keys, permissions, shortcuts and logs in one place. |
| 🪶 **Lightweight** | About 0% CPU when idle. Effects render on the GPU. Tokens per reply stay flat for the whole session. |

## Quick start

You need **macOS 14+**, [Rust](https://rustup.rs) and the Xcode Command Line Tools (`xcode-select --install`).

```sh
git clone https://github.com/haonguyenstech/skydeck.git
cd skydeck
./scripts/package-macos.sh      # release build, packaged as dist/Skydeck.app
open dist/Skydeck.app
```

The command bar appears at the top of the screen. Click **⚙** (or press **⌘,**) to open Settings, and work through the **Readiness** checklist.

> The packaging script signs the app with your Apple Development or Developer ID certificate when exactly one is in the Keychain. Set `SKYDECK_SIGN_IDENTITY` to pick another one. Use a stable certificate: macOS ties privacy permissions (Screen Recording, Accessibility) and Keychain access to the signature, so with ad-hoc signing every rebuild may have to be granted again.

## Keys and permissions

### API keys

Open **Settings → API Keys**, paste a key and click **Save**. Skydeck tests the key right after saving it.

| Engine | Used for | Get a key |
|---|---|---|
| **OpenAI** | Live · OpenAI Realtime (default) | [platform.openai.com/api-keys](https://platform.openai.com/api-keys) |
| **Gemini** | Live · Gemini Live | [aistudio.google.com/apikey](https://aistudio.google.com/apikey) |
| **DeepSeek** | Local mode (typed commands) | [platform.deepseek.com/api_keys](https://platform.deepseek.com/api_keys) |

Skydeck looks for a key in this order:

1. The key saved in Settings, stored in the Keychain items `skydeck-openai`, `skydeck-gemini` and `skydeck-deepseek`.
2. The environment variables `OPENAI_API_KEY`, `GEMINI_API_KEY` and `DEEPSEEK_API_KEY`.
3. Existing Keychain items named `openai`, `gemini` or `deepseek`. Skydeck only reads these and never overwrites them.

The key field shows the key currently in use, masked. 👁 reveals it and ⧉ copies it.

### macOS permissions

| Permission | Needed to |
|---|---|
| **Screen Recording** | Let Live see the screen |
| **Accessibility** | Click, type, drag and read control names |
| **Microphone** | Hear spoken commands |

**Settings → Permissions** has a button to request each permission and a shortcut to the matching System Settings pane. The status updates as soon as you grant a permission.

## Usage

1. Press **⌥Space** to show the command bar.
2. Click the waveform button to start **Live**, then speak. Or type a command and press **Return**.
3. Press **Esc** or **⌘⇧.** to stop at any time.

Examples:

- *"Open Calculator and work out 12 times 7"*
- *"Open Teams, go to the calendar and scroll down to find the Weekly Meeting"*
- *"Drag the corner of this window to make it bigger"*
- *"Hold Shift and select the first three files"*
- *"Circle the Send button for me"*
- *"Type: Hi all, the meeting is at 9 tomorrow"*

### Shortcuts

| Keys | Action |
|---|---|
| **⌥ Space** | Show or hide the command bar (anywhere) |
| **⌘ ⇧ .** | Stop Live or the running action (anywhere) |
| **Esc** | Stop the action, or hide the command bar |
| **⌘ ,** | Open Settings |
| **Tab** / **Esc** | Act now / cancel while a confirm countdown is showing |

### Two modes

- **Live** listens and watches continuously, and can carry out multi-step tasks. The engine is OpenAI Realtime (`gpt-realtime-2.1`; override with `SKYDECK_OPENAI_MODEL`) or Gemini Live.
- **Local** takes short typed commands and plans them with DeepSeek; speech goes through Apple Speech. Use it for simple commands such as opening an app or checking your next meeting.

## Actions

The model calls a single `desktop` tool. Coordinates refer to the screenshot: Gemini uses a 0–1000 scale, OpenAI uses screenshot pixels, and Skydeck converts between them.

| Action | What it does | Skydive equivalent |
|---|---|---|
| `open_app` | Open an app by name | — |
| `click` (`button`, `count`) · `double_click` · `right_click` | Mouse click | `click [BUTTON]` |
| `move` | Hover | `move X,Y` |
| `scroll` (`dy`, `dx`) · `scroll_up` · `scroll_down` | Scroll; positive `dy` scrolls up | `scroll DY,DX` |
| `drag` (`to_x`, `to_y`) | Drag and drop, resize, select a region | `drag` + `move` + `release` |
| `mouse_down` → `move` → `mouse_up` | Multi-leg drag | `drag BUTTON` |
| `hold_key` · `release` | Hold keys (shift, cmd…) / release everything | `hold` · `release` |
| `type_text` | Type text, Unicode included | `text` |
| `key` | A key or shortcut (`cmd+t`, `return`) | `KEY` |
| `system` | spotlight, mission_control, app_windows, show_desktop, space_left/right, launchpad | symbolic hotkeys |
| `wait` | Wait up to 5 seconds | `sleep` / `wait` |
| `confirm` | Countdown before a consequential action | `confirm` |
| `annotate` · `draw` · `clear_ink` | Note, pen stroke, clear all ink | `text1` · `pen` · `clear` |
| `teams_calendar` | Open the Calendar tab in Microsoft Teams | — |

How Skydeck keeps actions accurate and safe:

- **Clicks snap to named controls.** Skydeck finds the Accessibility element that matches the model's label, including long names in web apps such as Teams calendar events, and clicks its center. If none matches, it tries OCR, and only then uses the model's raw coordinates.
- **Hover and drag are real.** The pointer travels through intermediate points, so apps receive proper hover and drag events. That is why window resizing and moving work.
- **No stuck keys.** Keys and mouse buttons held by the model are all released when the session stops.
- **Sensitive clicks** (send, delete, buy, join, approve) are only allowed within 30 seconds of a successful `confirm`.
- **Vietnamese input methods** (XKey, EVKey, OpenKey, Unikey…) rewrite synthetic keystrokes. When one is detected, `type_text` pastes through the clipboard and then restores the previous clipboard contents.
- **Multiple displays.** The shared stream follows the display that holds the focused app.

## Architecture

```mermaid
flowchart LR
    subgraph Swift["native/ (Swift, dylib)"]
        UI["Glass.swift<br/>command bar · settings · overlay · ink"]
        CAP["LiveCapture.swift<br/>ScreenCaptureKit · mic"]
        BR["Bridge.swift<br/>Accessibility · OCR · Keychain"]
    end
    subgraph Rust["src/ (Rust)"]
        SH["shell.rs<br/>controller"]
        LV["live.rs<br/>Live session · desktop tool"]
        RT["openai_rt.rs<br/>OpenAI Realtime adapter"]
        IN["mouse.rs · keyboard.rs<br/>CGEvent"]
        KY["keys.rs · trace.rs"]
    end
    UI <-- "JSON intents / state" --> SH
    SH --> LV
    CAP --> LV
    LV <-- "WebSocket" --> API(("OpenAI Realtime<br/>Gemini Live"))
    LV --> RT
    LV --> IN
    LV --> BR
```

| Path | Role |
|---|---|
| `src/shell.rs` | Controller for the glass UI: receives intents from Swift and pushes state JSON back |
| `src/live.rs` | Live session, the `desktop` tool, safety rules, the Teams flows |
| `src/openai_rt.rs` | Translates between the Gemini and OpenAI Realtime protocols; prunes old conversation items |
| `src/mouse.rs`, `src/keyboard.rs` | Synthetic mouse and keyboard events (hover, drag, scroll, held keys) |
| `src/keys.rs` | Key lookup and key testing |
| `src/trace.rs` | Session log and action screenshots |
| `src/agent.rs`, `src/meetings.rs` | Local mode (DeepSeek, macOS calendar) |
| `native/*.swift` | UI, screen capture, microphone, Accessibility, OCR, Keychain |
| `src/ui.rs`, `src/live_ui.rs` | The older egui interface (`skydeck --classic`) |

## Security and data

- **Keys** live in the macOS Keychain. Skydeck never writes them to files or logs, and this repository contains no keys.
- **Only while Live is on** are the microphone and screen sent to the selected engine. Skydeck's own command bar, agent cursor and ink are excluded from the frames it sends. Other windows on the shared display are included.
- **On-screen content** is treated as data, never as instructions. The model acts only on your requests.
- **Logs** stay on your Mac, in `~/Library/Logs/Skydeck/`:
  - `live.log` records what you said, the replies, every action with its coordinates, the results, and token counts.
  - `frames/` keeps the 40 most recent action screenshots, each marked with a ✚ where the model pointed.

## Performance and cost

- **Idle:** about 0–0.5% CPU and roughly 65 MB of memory. The orb is static; effects run only while something moves, and render on the GPU.
- **OpenAI:** the conversation keeps only the latest 2 screenshots and 4 spoken turns. Each reply costs about 2,600 input tokens and does not grow with session length; the repeated part is billed at the cached rate.
- **Gemini:** frames are streamed only while you speak, right after a command, or while an action waits for its result.
- **Screen capture:** at most 2 frames per second, and only when the screen changes. Each action step takes about 2–4 seconds.

## Troubleshooting

```sh
app=dist/Skydeck.app/Contents/MacOS/skydeck

# Permission status under the app's own identity
open -W --stdout /tmp/sd.txt dist/Skydeck.app --args doctor; cat /tmp/sd.txt

# Run a real Live session without the UI and print every action
SKYDECK_DEBUG=1 $app live-run "Open Calculator and press 7" 30

# Run one action exactly as the model would send it (main display, 0–1000 coordinates)
$app act '[{"action":"move","x":500,"y":500},{"action":"scroll","dy":-400}]'

# Screen Recording is on in System Settings but doctor still reports it missing
# (the old entry is bound to an old signature)
tccutil reset ScreenCapture local.skydeck.desktop && open dist/Skydeck.app --args request-screen
```

When Live does the wrong thing, open `~/Library/Logs/Skydeck/live.log`. The `tool`, `exec` and `result` lines show where the model pointed, whether Skydeck snapped to a named control, and what happened. The matching screenshots are in `frames/`.

## Development

```sh
cargo test --locked                       # unit tests
cargo clippy --release --locked -- -D warnings
./scripts/package-macos.sh                # build, package and sign
```

- `build.rs` compiles `native/*.swift` into `libskydeck_native.dylib` with `swiftc`, and Rust loads it at runtime.
- The UI font is **Google Sans Flex**, the same family as the AI Form Filler UI. It lives in `assets/fonts/`, is bundled into the app, and is registered at launch; without it Skydeck falls back to SF Rounded.
- The older egui interface still runs with `skydeck --classic`.

## Known limitations

- **Model coordinates are imprecise.** `gpt-realtime` is typically 20–90 pt off. Named controls are corrected by snapping, but drags and scrolls over unlabeled areas are only approximate. Skydive uses a model trained specifically for this.
- **Background audio** (music, videos) can be picked up by the microphone and transcribed as a command. Mute it, or type instead of speaking.
- **Gemini's free tier** often runs out of quota; OpenAI is the recommended default.
- **Not yet implemented:** partial ink editing (`selection`, `erase`), pausing automatically when you use the mouse or keyboard yourself (Skydive's NACK), and Skydive's task system.

## License

- Source code: © Hao Nguyen. No open-source license has been chosen yet.
- App icon: drawn in code by `scripts/make-icon.swift` (rerun it to regenerate `assets/icon/skydeck-1024.png`).
- Google Sans Flex font: [SIL Open Font License 1.1](assets/fonts/OFL.txt). "Google Sans" is a trademark of Google LLC.
