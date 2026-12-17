//! API keys for the three engines. Order: the key saved in Skydeck's own Keychain item
//! (Settings → API Keys), then the environment variable, then legacy Keychain items
//! other tools on this Mac already use (read only; never overwritten).

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    OpenAi,
    Gemini,
    DeepSeek,
}

/// Bumped whenever keys change, so cached clients re-read them.
static EPOCH: AtomicU64 = AtomicU64::new(0);

pub fn epoch() -> u64 {
    EPOCH.load(Ordering::Acquire)
}

pub fn changed() {
    EPOCH.fetch_add(1, Ordering::AcqRel);
}

impl Service {
    pub const ALL: [Service; 3] = [Service::OpenAi, Service::Gemini, Service::DeepSeek];

    pub fn id(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Gemini => "gemini",
            Self::DeepSeek => "deepseek",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|service| service.id() == id)
    }

    /// Skydeck's own Keychain service (written by the Settings window).
    pub fn own(self) -> &'static str {
        match self {
            Self::OpenAi => "skydeck-openai",
            Self::Gemini => "skydeck-gemini",
            Self::DeepSeek => "skydeck-deepseek",
        }
    }

    fn env(self) -> &'static str {
        match self {
            Self::OpenAi => "OPENAI_API_KEY",
            Self::Gemini => "GEMINI_API_KEY",
            Self::DeepSeek => "DEEPSEEK_API_KEY",
        }
    }

    fn legacy(self) -> &'static [&'static str] {
        match self {
            Self::OpenAi => &["openai", "deskdive-openai"],
            Self::Gemini => &["gemini"],
            Self::DeepSeek => &["deepseek"],
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Gemini",
            Self::DeepSeek => "DeepSeek",
        }
    }
}

/// Where a key came from, for the Settings window.
#[derive(Debug, PartialEq, Eq)]
pub enum Source {
    Skydeck,
    Env(&'static str),
    Keychain(&'static str),
}

fn legacy_keychain(service: &str) -> Option<String> {
    let output = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", service, "-w"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let key = std::str::from_utf8(&output.stdout).ok()?.trim();
    (output.status.success() && !key.is_empty()).then(|| key.to_owned())
}

pub fn lookup(service: Service) -> Option<(String, Source)> {
    if let Some(key) = crate::native::key_get(service.own()) {
        return Some((key, Source::Skydeck));
    }
    if let Some(key) = std::env::var(service.env())
        .ok()
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty())
    {
        return Some((key, Source::Env(service.env())));
    }
    service
        .legacy()
        .iter()
        .find_map(|name| legacy_keychain(name).map(|key| (key, Source::Keychain(name))))
}

pub fn get(service: Service) -> Result<String> {
    lookup(service).map(|(key, _)| key).with_context(|| {
        format!(
            "No {} key yet. Open Settings (⋯) → API Keys to add one.",
            service.name()
        )
    })
}

/// `sk-…a1b2`: enough to recognise a key without revealing it.
fn hint(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        return "••••".into();
    }
    let head: String = chars.iter().take(3).collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

/// `{ "openai": {"source": "...", "hint": "...", "own": bool} | null, ... }`
pub fn status() -> Value {
    let mut out = serde_json::Map::new();
    for service in Service::ALL {
        let entry = match lookup(service) {
            Some((key, source)) => {
                let (label, own) = match source {
                    Source::Skydeck => ("Skydeck (Keychain)".to_owned(), true),
                    Source::Env(name) => (format!("environment variable {name}"), false),
                    Source::Keychain(name) => (format!("Keychain “{name}”"), false),
                };
                // Full value too: the Settings window shows it masked, revealable on demand.
                // It stays in this process (Rust → Swift callback), never in logs.
                json!({"source": label, "hint": hint(&key), "own": own, "value": key})
            }
            None => Value::Null,
        };
        out.insert(service.id().into(), entry);
    }
    Value::Object(out)
}

/// Checks the active key with a cheap authenticated request.
pub fn test(service: Service) -> Result<String> {
    let key = get(service)?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    let request = match service {
        Service::OpenAi => client
            .get("https://api.openai.com/v1/models")
            .bearer_auth(&key),
        Service::DeepSeek => client
            .get("https://api.deepseek.com/models")
            .bearer_auth(&key),
        Service::Gemini => client
            .get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=1")
            .header("x-goog-api-key", &key),
    };
    let response = request
        .send()
        .with_context(|| format!("Could not connect to {}.", service.name()))?;
    let status = response.status();
    match status.as_u16() {
        200..=299 => Ok("Key is valid.".into()),
        400 | 401 | 403 => bail!("Key was rejected ({status})."),
        429 => bail!("The key is valid but its quota is exhausted (429)."),
        _ => bail!("{} returned {status}.", service.name()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn hints_never_reveal_the_key() {
        assert_eq!(super::hint("sk-proj-abcdefghijkl1234"), "sk-…1234");
        assert_eq!(super::hint("short"), "••••");
    }
}
