use crate::{
    desktop,
    mouse::{MouseOperation, ScrollDirection},
};
use anyhow::{Context, Result, bail};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub const MODEL: &str = "deepseek-flash";
const SYSTEM_PROMPT: &str = r#"You are the intent router for a Mac assistant. Return one JSON object and no markdown.
Supported actions:
{"action":"open","app":"teams|calendar|finder|notes|calculator|edge"}
{"action":"teams_calendar"}
{"action":"next_teams_meeting"}
{"action":"mouse","operation":"click|move","label":"exact visible label","app":null}
{"action":"scroll","direction":"up|down"}
{"action":"reply","text":"brief answer or say the requested action is unavailable"}
For a mouse action, use app only if asked to open/target that app (use the same app IDs as open). Keep labels short and literal; for the Teams Calendar tab use Calendar. Use teams_calendar for opening that view without an explicit mouse request. Use next_teams_meeting to look up the next meeting. When the request includes an unsupported action or multiple unrelated steps, reply with what is available. If the requested app is unclear, ask for the app name in reply; never substitute an app. Reply in the user's language."#;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum App {
    Teams,
    Calendar,
    Finder,
    Notes,
    Calculator,
    Edge,
}

impl App {
    pub fn name(self) -> &'static str {
        match self {
            Self::Teams => "Microsoft Teams",
            Self::Calendar => "Calendar",
            Self::Finder => "Finder",
            Self::Notes => "Notes",
            Self::Calculator => "Calculator",
            Self::Edge => "Microsoft Edge",
        }
    }

    pub fn bundle(self) -> &'static str {
        match self {
            Self::Teams => "com.microsoft.teams2",
            Self::Calendar => "com.apple.iCal",
            Self::Finder => "com.apple.finder",
            Self::Notes => "com.apple.Notes",
            Self::Calculator => "com.apple.calculator",
            Self::Edge => "com.microsoft.edgemac",
        }
    }
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Open {
        app: App,
    },
    TeamsCalendar,
    NextTeamsMeeting,
    Mouse {
        operation: MouseOperation,
        label: String,
        #[serde(default)]
        app: Option<App>,
    },
    Scroll {
        direction: ScrollDirection,
    },
    Reply {
        text: String,
    },
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    #[serde(default)]
    pub prompt_cache_hit_tokens: u32,
}

#[derive(Serialize)]
pub struct Outcome {
    pub message: String,
    pub source: &'static str,
    pub duration_ms: u128,
    pub model_ms: u128,
    pub usage: Usage,
    pub action: Action,
    pub executed: bool,
    pub error: Option<String>,
}

#[derive(Deserialize)]
struct Completion {
    choices: Vec<Choice>,
    usage: Usage,
}

#[derive(Deserialize)]
struct Choice {
    message: Message,
    finish_reason: String,
}

#[derive(Deserialize)]
struct Message {
    content: String,
}

pub struct Engine {
    client: Client,
    key: Option<String>,
    key_epoch: u64,
}

impl Engine {
    pub fn new() -> Result<Self> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(9))
            .pool_idle_timeout(Duration::from_secs(120))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("Couldn't set up the DeepSeek connection")?;
        Ok(Self {
            client,
            key: None,
            key_epoch: 0,
        })
    }

    fn credential(&mut self) -> Result<&str> {
        // Re-read after the Settings window saves a new key.
        if self.key.is_none() || self.key_epoch != crate::keys::epoch() {
            self.key_epoch = crate::keys::epoch();
            self.key = Some(crate::keys::get(crate::keys::Service::DeepSeek)?);
        }
        self.key
            .as_deref()
            .context("Couldn't read the DeepSeek key")
    }

    fn plan_with_model(&mut self, prompt: &str) -> Result<(Action, Usage)> {
        let key = self.credential()?.to_owned();
        let request = self
            .client
            .post("https://api.deepseek.com/chat/completions")
            .bearer_auth(key)
            .json(&json!({
                "model": MODEL,
                "thinking": {"type": "disabled"},
                "temperature": 0,
                "max_tokens": 120,
                "response_format": {"type": "json_object"},
                "messages": [
                    {"role": "system", "content": SYSTEM_PROMPT},
                    {"role": "user", "content": prompt}
                ]
            }));
        // A connection failure happens before the request reaches DeepSeek.
        let retry = request.try_clone();
        let response = match request.send() {
            Err(error) if error.is_connect() && retry.is_some() => retry
                .context("Couldn't retry the DeepSeek connection")?
                .send(),
            result => result,
        }
        .context("Couldn't connect to DeepSeek")?;
        if !response.status().is_success() {
            bail!("DeepSeek returned HTTP {}", response.status().as_u16());
        }
        let response: Completion = response.json().context("Invalid DeepSeek response")?;
        let choice = response
            .choices
            .first()
            .context("DeepSeek returned no content")?;
        if choice.finish_reason != "stop" {
            bail!(
                "DeepSeek didn't finish the action ({})",
                choice.finish_reason
            );
        }
        let action = serde_json::from_str(&choice.message.content)
            .context("DeepSeek returned an action outside the supported list")?;
        Ok((action, response.usage))
    }

    pub fn run(
        &mut self,
        prompt: &str,
        force_model: bool,
        dry_run: bool,
        interactive: bool,
        cancel: &AtomicBool,
    ) -> Result<Outcome> {
        let start = Instant::now();
        let prompt = prompt.trim();
        if prompt.is_empty() || prompt.chars().count() > 600 {
            bail!("Enter a request of 1 to 600 characters.");
        }
        let (action, source, usage, model_ms) = match local_action(prompt).filter(|_| !force_model)
        {
            Some(action) => (action, "Mac", Usage::default(), 0),
            None => {
                let (action, usage) = self.plan_with_model(prompt)?;
                (action, "DeepSeek", usage, start.elapsed().as_millis())
            }
        };
        if cancel.load(Ordering::Acquire) {
            bail!("Stopped before performing the action.");
        }

        let mut error = None;
        let mut executed = false;
        let message = match &action {
            Action::Reply { text } => text.clone(),
            action if dry_run => format!("Plan: {}.", description(action)),
            action => match desktop::execute(action, interactive, cancel) {
                Ok(message) => {
                    executed = true;
                    message
                }
                Err(reason) => {
                    let message = reason.to_string();
                    error = Some(message.clone());
                    message
                }
            },
        };
        Ok(Outcome {
            message,
            source,
            duration_ms: start.elapsed().as_millis(),
            model_ms,
            usage,
            action,
            executed,
            error,
        })
    }
}

fn description(action: &Action) -> String {
    match action {
        Action::Open { app } => format!("open {}", app.name()),
        Action::TeamsCalendar => "open Calendar in Microsoft Teams".into(),
        Action::NextTeamsMeeting => "find the next Teams meeting in the macOS calendar".into(),
        Action::Mouse {
            operation,
            label,
            app,
        } => {
            let verb = match operation {
                MouseOperation::Click => "click",
                MouseOperation::Move => "move the mouse to",
            };
            match app {
                Some(app) => format!("open {} then {verb} “{label}”", app.name()),
                None => format!("{verb} “{label}”"),
            }
        }
        Action::Scroll { direction } => match direction {
            ScrollDirection::Up => "scroll up".into(),
            ScrollDirection::Down => "scroll down".into(),
        },
        Action::Reply { .. } => "reply".into(),
    }
}

pub fn normalize(input: &str) -> String {
    let text: String = input
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .map(|c| if c == 'đ' { 'd' } else { c })
        .collect();
    text.trim()
        .trim_end_matches(['.', '!', '?'])
        .trim_end()
        .to_owned()
}

fn local_action(prompt: &str) -> Option<Action> {
    let normalized = normalize(prompt);
    let normalized = normalized.as_str();
    if let Some(action) = local_mouse(normalized, None) {
        return Some(action);
    }
    if let Some(action) = [" roi ", " va ", " then ", " and "]
        .into_iter()
        .find_map(|separator| {
            let (opening, instruction) = normalized.split_once(separator)?;
            let app = opening
                .strip_prefix("mo ")
                .or_else(|| opening.strip_prefix("open "))?;
            if matches!(app, "tim" | "tims") {
                let action = local_mouse(instruction, Some(App::Teams))?;
                if let Action::Mouse {
                    operation,
                    label,
                    app,
                } = action
                    && matches!(label.as_str(), "ca lin" | "ca len" | "calendar" | "lich")
                {
                    return Some(Action::Mouse {
                        operation,
                        label: "calendar".into(),
                        app,
                    });
                }
                return None;
            }
            local_mouse(instruction, Some(app_named(app)?))
        })
    {
        return Some(action);
    }
    let action = match normalized {
        "cuon len" | "scroll up" => {
            return Some(Action::Scroll {
                direction: ScrollDirection::Up,
            });
        }
        "cuon xuong" | "scroll down" => {
            return Some(Action::Scroll {
                direction: ScrollDirection::Down,
            });
        }
        "lich teams"
        | "xem lich teams"
        | "mo lich teams"
        | "teams calendar"
        | "open teams calendar" => {
            return Some(Action::TeamsCalendar);
        }
        "cuoc hop teams tiep theo" | "xem cuoc hop teams tiep theo" | "next teams meeting" => {
            return Some(Action::NextTeamsMeeting);
        }
        text => text
            .strip_prefix("mo ")
            .or_else(|| text.strip_prefix("open "))?,
    };
    Some(Action::Open {
        app: app_named(action)?,
    })
}

fn app_named(name: &str) -> Option<App> {
    Some(match name {
        "teams" | "team" | "microsoft teams" => App::Teams,
        "calendar" | "lich" => App::Calendar,
        "finder" => App::Finder,
        "notes" | "ghi chu" => App::Notes,
        "calculator" | "may tinh" => App::Calculator,
        "edge" | "microsoft edge" => App::Edge,
        _ => return None,
    })
}

fn local_mouse(text: &str, app: Option<App>) -> Option<Action> {
    [
        ("bam ", MouseOperation::Click),
        ("nhap chuot vao ", MouseOperation::Click),
        ("click ", MouseOperation::Click),
        ("dua chuot den ", MouseOperation::Move),
        ("move mouse to ", MouseOperation::Move),
    ]
    .into_iter()
    .find_map(|(prefix, operation)| {
        let label = text.strip_prefix(prefix)?;
        let label = label
            .strip_prefix("vao ")
            .or_else(|| label.strip_prefix("nut "))
            .unwrap_or(label);
        let label = if app == Some(App::Teams)
            && matches!(label, "ca lin" | "ca len" | "lich teams" | "lich hop")
        {
            "calendar"
        } else {
            label
        };
        let compound = [" roi ", " va ", " and ", " then "]
            .iter()
            .any(|join| label.contains(join));
        (!label.is_empty() && !compound).then(|| Action::Mouse {
            operation,
            label: label.to_owned(),
            app,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_router_matches_only_whole_commands() {
        assert_eq!(
            local_action("  MỞ LỊCH TEAMS!  ").unwrap(),
            Action::TeamsCalendar
        );
        assert_eq!(
            local_action("Mở máy tính"),
            Some(Action::Open {
                app: App::Calculator
            })
        );
        assert_eq!(local_action("mở Teams rồi gửi tin"), None);
        assert_eq!(local_action("đừng mở Teams"), None);
    }

    #[test]
    fn recognizes_bounded_two_step_spoken_commands() {
        let action = Some(Action::Mouse {
            operation: MouseOperation::Click,
            label: "calendar".into(),
            app: Some(App::Teams),
        });
        assert_eq!(local_action("Mở Teams rồi bấm Calendar."), action);
        assert_eq!(local_action("Open Teams and click Calendar."), action);
        assert_eq!(local_action("Mở tim rồi bấm ca Lin"), action);
        assert!(local_action("Mở tim rồi bấm OK").is_none());
        assert!(local_action("Mở Teams rồi bấm Calendar rồi gửi").is_none());
        assert!(local_action("Đừng bấm Calendar").is_none());
    }

    #[test]
    fn unknown_desktop_targets_and_arguments_fail_schema() {
        assert!(serde_json::from_str::<Action>(r#"{"action":"open","app":"terminal"}"#).is_err());
        assert!(serde_json::from_str::<Action>(r#"{"action":"shell","text":"echo bad"}"#).is_err());
        assert!(
            serde_json::from_str::<Action>(r#"{"action":"open","app":"teams","arguments":["x"]}"#)
                .is_err()
        );
    }
}
