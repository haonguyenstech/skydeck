//! Always-on session log for Live: `~/Library/Logs/Skydeck/live.log` (rotated at 4 MB)
//! plus the screenshots the model acted on, annotated with where it pointed.

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::Mutex,
};

static LOCK: Mutex<()> = Mutex::new(());
const MAX_LOG: u64 = 4 * 1024 * 1024;
const KEEP_FRAMES: usize = 40;

pub fn dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let dir = PathBuf::from(home).join("Library/Logs/Skydeck");
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn stamp() -> String {
    chrono::Local::now().format("%H:%M:%S%.3f").to_string()
}

/// Appends one line. Also echoes to stderr when `SKYDECK_DEBUG` is set.
pub fn line(message: impl AsRef<str>) {
    let message = message.as_ref();
    if std::env::var_os("SKYDECK_DEBUG").is_some() {
        eprintln!("[skydeck] {message}");
    }
    let Some(dir) = dir() else { return };
    let _guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = dir.join("live.log");
    if fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_LOG) {
        let _ = fs::rename(&path, dir.join("live.1.log"));
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let date = chrono::Local::now().format("%Y-%m-%d");
        let _ = writeln!(file, "{date} {} {}", stamp(), message.replace('\n', " ⏎ "));
    }
}

/// Saves the screenshot (base64 JPEG) the model acted on, with markers at the model's
/// points (picture-relative 0–1000). Returns the file name for the log line.
pub fn frame(base64: &str, marks: &[(f64, f64)]) -> Option<String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let dir = dir()?.join("frames");
    fs::create_dir_all(&dir).ok()?;
    let bytes = STANDARD.decode(base64).ok()?;
    let mut picture = image::load_from_memory(&bytes).ok()?.to_rgb8();
    let (width, height) = picture.dimensions();
    for (x, y) in marks {
        let cx = (x / 1000.0 * f64::from(width)).round() as i64;
        let cy = (y / 1000.0 * f64::from(height)).round() as i64;
        for d in -14..=14_i64 {
            for t in -1..=1_i64 {
                for (px, py) in [(cx + d, cy + t), (cx + t, cy + d)] {
                    if px >= 0 && py >= 0 && (px as u32) < width && (py as u32) < height {
                        picture.put_pixel(px as u32, py as u32, image::Rgb([255, 0, 64]));
                    }
                }
            }
        }
    }
    let name = format!("{}.jpg", chrono::Local::now().format("%H%M%S%3f"));
    picture.save(dir.join(&name)).ok()?;
    if let Ok(entries) = fs::read_dir(&dir) {
        let mut files: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        files.sort();
        let excess = files.len().saturating_sub(KEEP_FRAMES);
        for old in files.into_iter().take(excess) {
            let _ = fs::remove_file(old);
        }
    }
    Some(name)
}
