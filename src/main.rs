mod agent;
mod capture;
mod desktop;
mod keyboard;
mod keys;
mod live;
mod live_ui;
mod meetings;
mod mouse;
mod native;
mod openai_rt;
mod shell;
mod teams_vision;
mod trace;
mod ui;

use anyhow::{Result, bail};
use std::sync::atomic::AtomicBool;

fn main() {
    if let Err(error) = run() {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        None => shell::launch(),
        Some("--classic") => ui::launch(),
        Some("live-smoke") => {
            let pcm = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("Missing 16 kHz PCM file."))?;
            let jpg = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("Missing JPEG image."))?;
            live::smoke(&pcm, &jpg)
        }
        Some("request-screen") => {
            println!("screen_recording={}", desktop::request_screen_capture());
            Ok(())
        }
        Some("doctor") => {
            println!("{}", serde_json::to_string_pretty(&desktop::doctor())?);
            Ok(())
        }
        Some("live-run") => {
            let prompt = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("Missing command."))?;
            let seconds = args.next().and_then(|s| s.parse().ok()).unwrap_or(45);
            live::run_cli(&prompt, seconds)
        }
        Some("act") => {
            let json = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("Missing action JSON."))?;
            live::act_cli(&json)
        }
        Some("native-path") => {
            println!("{}", env!("SKYDECK_NATIVE_DYLIB"));
            Ok(())
        }
        Some("--help") => {
            println!(
                "Skydeck\n  skydeck              glass UI (default)\n  skydeck --classic    old egui UI\n  skydeck run [--model] [--plan] \"command\"\n  skydeck act '<json>'   run a Live action (diagnostics)\n  skydeck live-run \"command\" [seconds]\n  skydeck doctor"
            );
            Ok(())
        }
        Some("voice-file") | Some("voice-plan") => {
            let mode = std::env::args().nth(1).unwrap_or_default();
            let path = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("Missing audio file path."))?;
            let locale = args.next().unwrap_or_else(|| "vi-VN".into());
            let transcript = native::voice_file(&path, &locale)?;
            if mode == "voice-plan" {
                let plan = agent::Engine::new()?.run(
                    &transcript,
                    false,
                    true,
                    false,
                    &AtomicBool::new(false),
                )?;
                println!(
                    "{}",
                    serde_json::json!({"transcript": transcript, "plan": plan})
                );
            } else {
                println!("{transcript}");
            }
            Ok(())
        }
        Some("locate-image") => {
            let path = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("Missing image path."))?;
            let label = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("Missing label to search for."))?;
            let reading = native::scan_file(&path)?;
            let (x, y) = mouse::resolve(&reading.labels, &label)?;
            println!("{}", serde_json::json!({"x": x, "y": y, "label": label}));
            Ok(())
        }
        Some("run") => {
            let mut model = false;
            let mut plan = false;
            let mut prompt = None;
            for arg in args {
                match arg.as_str() {
                    "--model" => model = true,
                    "--plan" => plan = true,
                    _ if prompt.is_none() => prompt = Some(arg),
                    _ => bail!("Use --help to see the syntax."),
                }
            }
            let Some(prompt) = prompt else {
                bail!("Missing command.")
            };
            let result =
                agent::Engine::new()?.run(&prompt, model, plan, false, &AtomicBool::new(false))?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            if result.error.is_some() {
                std::process::exit(2);
            }
            Ok(())
        }
        Some(_) => bail!("Use --help to see the syntax."),
    }
}
