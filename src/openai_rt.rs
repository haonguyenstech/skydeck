//! OpenAI Realtime backend for Live mode.
//!
//! The Live session logic speaks Gemini-shaped JSON. This adapter sits at the WebSocket
//! boundary: outgoing Gemini messages become Realtime client events and Realtime server
//! events come back as the Gemini shapes the session already handles, so tool
//! execution, accessibility snapping and safety rules stay shared.

use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

pub const DEFAULT_MODEL: &str = "gpt-realtime-2.1";
const ENDPOINT: &str = "wss://api.openai.com/v1/realtime";

pub fn model() -> String {
    std::env::var("SKYDECK_OPENAI_MODEL")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_MODEL.to_owned())
}

/// `OPENAI_API_KEY`, else Keychain items `openai` or `deskdive-openai`.
pub fn credential() -> Result<String> {
    crate::keys::get(crate::keys::Service::OpenAi)
}

pub fn has_credential() -> bool {
    credential().is_ok()
}

pub fn url() -> String {
    format!("{ENDPOINT}?model={}", model())
}

/// Converts the Gemini function declaration into a Realtime function tool.
fn schema(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let value = if key == "type" {
                        value
                            .as_str()
                            .map_or_else(|| value.clone(), |kind| json!(kind.to_lowercase()))
                    } else {
                        schema(value)
                    };
                    (key.clone(), value)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(schema).collect()),
        other => other.clone(),
    }
}

pub fn session_update(instructions: &str, gemini_setup: &Value) -> Value {
    let tools: Vec<Value> = gemini_setup
        .pointer("/setup/tools/0/functionDeclarations")
        .and_then(Value::as_array)
        .map(|declarations| {
            declarations
                .iter()
                .map(|declaration| {
                    json!({
                        "type": "function",
                        "name": declaration["name"],
                        "description": declaration["description"],
                        "parameters": pixel_units(schema(&declaration["parameters"])),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({"type": "session.update", "session": {
        "type": "realtime",
        "instructions": format!("{instructions} Each user turn may include a screenshot of the shared display; coordinates for desktop are pixel coordinates on the latest screenshot, whose size is stated with it; this replaces any 0–1000 convention above. Prefer giving the exact visible label: the app snaps clicks to the matching control. Ignore background speech, music, TV or lyrics that are not a request addressed to you; if an utterance is not a clear request, do nothing and stay silent. Finish every step of a multi-step request: after each tool result, call the next step until all are done."),
        "output_modalities": ["text"],
        "audio": {"input": {
            "format": {"type": "audio/pcm", "rate": 24000},
            "transcription": {"model": "gpt-4o-mini-transcribe"},
            "turn_detection": {
                // Higher threshold and no barge-in: background music or TV must not cancel
                // a multi-step action chain that is already running.
                "type": "server_vad", "threshold": 0.7, "prefix_padding_ms": 300,
                "silence_duration_ms": 500, "create_response": true, "interrupt_response": false
            }
        }},
        "tools": tools,
        "tool_choice": "auto"
    }})
}

/// The shared tool schema describes 0–1000 coordinates (Gemini's convention); OpenAI
/// models ground better in screenshot pixels, so the descriptions say so here.
fn pixel_units(schema: Value) -> Value {
    let text = schema.to_string().replace("0–1000", "screenshot pixels");
    serde_json::from_str(&text).unwrap_or(schema)
}

/// Converts pixel coordinates the OpenAI model gave on a `width`×`height` screenshot to
/// the 0–1000 picture scale the action layer uses.
pub fn normalize_args(args: &mut Value, (width, height): (u32, u32)) {
    let Some(object) = args.as_object_mut() else {
        return;
    };
    let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
    for (key, span) in [("x", w), ("to_x", w), ("y", h), ("to_y", h)] {
        if let Some(value) = object.get(key).and_then(Value::as_f64) {
            object.insert(key.into(), json!(value * 1000.0 / span));
        }
    }
    if let Some(points) = object.get("points").and_then(Value::as_str) {
        let cleaned: String = points
            .chars()
            .map(|c| {
                if c.is_ascii_digit() || c == '.' || c == '-' {
                    c
                } else {
                    ' '
                }
            })
            .collect();
        let numbers: Vec<f64> = cleaned
            .split_whitespace()
            .filter_map(|n| n.parse().ok())
            .collect();
        let converted: Vec<String> = numbers
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[x, y]| format!("{:.1},{:.1}", x * 1000.0 / w, y * 1000.0 / h))
            .collect();
        object.insert("points".into(), json!(converted.join(" ")));
    }
}

/// Linear 16 kHz → 24 kHz resampler for PCM16 mono packets, continuous across packets.
#[derive(Default)]
pub struct Resampler {
    previous: Option<f32>,
    phase: f64,
}

impl Resampler {
    pub fn push(&mut self, pcm16k: &[u8]) -> Vec<u8> {
        let (samples, _) = pcm16k.as_chunks::<2>();
        let mut input: Vec<f32> = Vec::with_capacity(samples.len() + 1);
        if let Some(previous) = self.previous {
            input.push(previous);
        }
        input.extend(
            samples
                .iter()
                .map(|bytes| f32::from(i16::from_le_bytes(*bytes))),
        );
        if input.len() < 2 {
            self.previous = input.last().copied();
            return Vec::new();
        }
        let mut output = Vec::with_capacity(input.len() * 3);
        let step = 2.0 / 3.0;
        let mut position = self.phase;
        let last = (input.len() - 1) as f64;
        while position < last {
            let index = position.floor() as usize;
            let fraction = (position - index as f64) as f32;
            let value = input[index] + (input[index + 1] - input[index]) * fraction;
            output
                .extend_from_slice(&(value.round().clamp(-32768.0, 32767.0) as i16).to_le_bytes());
            position += step;
        }
        self.phase = position - last;
        self.previous = input.last().copied();
        output
    }
}

/// Client-side state of the Realtime conversation.
#[derive(Default)]
pub struct Link {
    resampler: Resampler,
    /// Latest screenshot, sent as a conversation item only when a response needs it.
    image: Option<String>,
    sent_image: Option<u64>,
    responding: bool,
    response_wanted: bool,
    /// Pixel size of the last screenshot shown to the model; its coordinates refer to it.
    picture: Option<(u32, u32)>,
    /// Conversation items kept for context. Every response re-reads the whole
    /// conversation, so old screenshots and utterances are deleted to bound tokens.
    images: std::collections::VecDeque<String>,
    utterances: std::collections::VecDeque<String>,
    next_item: u64,
}

/// Screenshots kept in the conversation (the latest is what matters; one earlier
/// picture lets the model compare before/after an action).
const KEEP_IMAGES: usize = 2;
/// Spoken user turns kept as audio; older ones are dropped (their effect is in the
/// assistant's replies and tool calls that stay).
const KEEP_UTTERANCES: usize = 4;

fn delete_item(id: &str) -> Value {
    // event_id marks our deletes so a "not found" race is ignored, not fatal.
    json!({"type": "conversation.item.delete", "event_id": format!("skydel_{id}"), "item_id": id})
}

/// Width and height from a base64 JPEG's SOF marker.
fn jpeg_size(base64: &str) -> Option<(u32, u32)> {
    let head = STANDARD
        .decode(
            base64
                .get(..base64.len().min(87_384))?
                .trim_end_matches('='),
        )
        .or_else(|_| STANDARD.decode(base64))
        .ok()?;
    let mut i = 2;
    while i + 9 < head.len() {
        if head[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = head[i + 1];
        let length = usize::from(u16::from_be_bytes([head[i + 2], head[i + 3]]));
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
            let height = u16::from_be_bytes([head[i + 5], head[i + 6]]);
            let width = u16::from_be_bytes([head[i + 7], head[i + 8]]);
            return (width > 0 && height > 0).then_some((u32::from(width), u32::from(height)));
        }
        i += 2 + length;
    }
    None
}

fn fingerprint(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

impl Link {
    /// Pixel size of the screenshot the model last saw.
    pub fn picture(&self) -> Option<(u32, u32)> {
        self.picture
    }

    fn image_item(&mut self) -> Vec<Value> {
        let Some(image) = self.image.as_ref() else {
            return Vec::new();
        };
        let print = fingerprint(image);
        if self.sent_image == Some(print) {
            return Vec::new();
        }
        self.sent_image = Some(print);
        let size = jpeg_size(image);
        let mut content = vec![
            json!({"type": "input_image", "image_url": format!("data:image/jpeg;base64,{image}"), "detail": "high"}),
        ];
        if let Some((width, height)) = size {
            self.picture = Some((width, height));
            content.push(json!({"type": "input_text", "text": format!(
                "Screenshot is {width}x{height} pixels. Give x, y, to_x, to_y and draw points as pixel coordinates in this screenshot (x 0–{width}, y 0–{height})."
            )}));
        }
        self.next_item += 1;
        let id = format!("skyimg_{}", self.next_item);
        let mut out = vec![json!({"type": "conversation.item.create", "item": {
            "id": id, "type": "message", "role": "user", "content": content
        }})];
        self.images.push_back(id);
        while self.images.len() > KEEP_IMAGES {
            if let Some(old) = self.images.pop_front() {
                out.push(delete_item(&old));
            }
        }
        out
    }

    fn create_response(&mut self, out: &mut Vec<Value>) {
        if self.responding {
            self.response_wanted = true;
        } else {
            self.responding = true;
            out.push(json!({"type": "response.create"}));
        }
    }

    /// Translates one Gemini-shaped client message into Realtime client events.
    pub fn outgoing(&mut self, message: &Value) -> Vec<Value> {
        let mut out = Vec::new();
        if let Some(input) = message.get("realtimeInput") {
            if let Some(data) = input.pointer("/audio/data").and_then(Value::as_str) {
                if let Ok(pcm) = STANDARD.decode(data) {
                    let resampled = self.resampler.push(&pcm);
                    if !resampled.is_empty() {
                        out.push(json!({"type": "input_audio_buffer.append", "audio": STANDARD.encode(resampled)}));
                    }
                }
            } else if let Some(data) = input.pointer("/video/data").and_then(Value::as_str) {
                self.image = Some(data.to_owned());
            } else if let Some(text) = input.get("text").and_then(Value::as_str) {
                out.extend(self.image_item());
                out.push(json!({"type": "conversation.item.create", "item": {
                    "type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]
                }}));
                self.create_response(&mut out);
            }
            // audioStreamEnd: server VAD already ends the turn on trailing silence.
        } else if let Some(responses) = message
            .pointer("/toolResponse/functionResponses")
            .and_then(Value::as_array)
        {
            out.extend(self.image_item());
            for response in responses {
                let Some(call_id) = response.get("id").and_then(Value::as_str) else {
                    continue;
                };
                out.push(json!({"type": "conversation.item.create", "item": {
                    "type": "function_call_output", "call_id": call_id,
                    "output": response.get("response").cloned().unwrap_or(Value::Null).to_string()
                }}));
            }
            self.create_response(&mut out);
        }
        out
    }

    /// Translates one Realtime server event into a Gemini-shaped message (possibly
    /// empty) plus client events that must be sent right away.
    pub fn incoming(&mut self, event: &Value) -> Result<(Value, Vec<Value>)> {
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let text = |key: &str| event.get(key).and_then(Value::as_str).unwrap_or_default();
        let mut send = Vec::new();
        let translated = match kind {
            "conversation.item.added" | "conversation.item.created" => {
                let item = event.get("item").unwrap_or(&Value::Null);
                let spoken = item.get("role").and_then(Value::as_str) == Some("user")
                    && item
                        .get("content")
                        .and_then(Value::as_array)
                        .is_some_and(|parts| {
                            parts.iter().any(|part| part["type"] == "input_audio")
                        });
                if let Some(id) = item.get("id").and_then(Value::as_str)
                    && spoken
                    && !self.utterances.iter().any(|known| known == id)
                {
                    self.utterances.push_back(id.to_owned());
                    while self.utterances.len() > KEEP_UTTERANCES {
                        if let Some(old) = self.utterances.pop_front() {
                            send.push(delete_item(&old));
                        }
                    }
                }
                json!({})
            }
            "input_audio_buffer.speech_started" => {
                // The response created at the end of this utterance needs the screen.
                send.extend(self.image_item());
                json!({})
            }
            "conversation.item.input_audio_transcription.delta" => {
                json!({"serverContent": {"inputTranscription": {"text": text("delta")}}})
            }
            "response.created" => {
                self.responding = true;
                json!({})
            }
            "response.output_text.delta" | "response.output_audio_transcript.delta" => {
                json!({"serverContent": {"outputTranscription": {"text": text("delta")}}})
            }
            "response.function_call_arguments.done" => {
                let args: Value = serde_json::from_str(text("arguments")).unwrap_or(Value::Null);
                json!({"toolCall": {"functionCalls": [{
                    "id": text("call_id"), "name": text("name"), "args": args
                }]}})
            }
            "response.done" => {
                self.responding = false;
                if std::mem::take(&mut self.response_wanted) {
                    self.responding = true;
                    send.push(json!({"type": "response.create"}));
                }
                let status = event
                    .pointer("/response/status")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if status == "failed" {
                    let reason = event
                        .pointer("/response/status_details/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("response failed");
                    bail!("OpenAI Realtime: {reason}");
                }
                if let Some(usage) = event.pointer("/response/usage") {
                    crate::trace::line(format!(
                        "tokens in={} (cached {}, text {}, audio {}, image {}) out={}",
                        usage["input_tokens"],
                        usage
                            .pointer("/input_token_details/cached_tokens")
                            .unwrap_or(&Value::Null),
                        usage
                            .pointer("/input_token_details/text_tokens")
                            .unwrap_or(&Value::Null),
                        usage
                            .pointer("/input_token_details/audio_tokens")
                            .unwrap_or(&Value::Null),
                        usage
                            .pointer("/input_token_details/image_tokens")
                            .unwrap_or(&Value::Null),
                        usage["output_tokens"],
                    ));
                }
                let mut message = json!({"serverContent": {"turnComplete": true}});
                if let Some(tokens) = event
                    .pointer("/response/usage/total_tokens")
                    .and_then(Value::as_u64)
                {
                    message["usageMetadata"] = json!({"totalTokenCount": tokens});
                }
                message
            }
            "error" => {
                let code = event
                    .pointer("/error/code")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let detail = event
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                let ours = event
                    .pointer("/error/event_id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.starts_with("skydel_"));
                if ours {
                    // A pruned item was already gone; nothing to do.
                    return Ok((json!({}), send));
                }
                match code {
                    // Benign races with server VAD.
                    "conversation_already_has_active_response" => {
                        self.response_wanted = true;
                        json!({})
                    }
                    "response_cancel_not_active" | "input_audio_buffer_commit_empty" => json!({}),
                    "insufficient_quota" => bail!(
                        "OpenAI reports the API key's quota is exhausted. Check billing at platform.openai.com."
                    ),
                    _ => return Err(anyhow!("OpenAI Realtime reported an error: {detail}")),
                }
            }
            _ => json!({}),
        };
        Ok((translated, send))
    }
}

pub fn is_ready(event: &Value) -> Result<bool> {
    match event.get("type").and_then(Value::as_str) {
        Some("session.updated") => Ok(true),
        Some("error") => {
            let detail = event
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Err(anyhow!(
                "OpenAI Realtime rejected the session setup: {detail}"
            ))
        }
        _ => Ok(false),
    }
}

pub fn request(
    url: &str,
    key: &str,
) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request> {
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue};
    let mut request = url
        .into_client_request()
        .context("Invalid OpenAI Realtime URL")?;
    request.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {key}")).context("Invalid API key")?,
    );
    Ok(request)
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_jpeg_size_and_converts_pixels() {
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        jpeg.extend([
            0xFF, 0xC0, 0x00, 0x11, 0x08, 0x03, 0x20, 0x05, 0x00, 0x03, 0, 0, 0, 0, 0, 0, 0, 0,
        ]);
        assert_eq!(super::jpeg_size(&STANDARD.encode(&jpeg)), Some((1280, 800)));
        let mut args = json!({"action": "drag", "x": 640, "y": 400, "to_x": 1280, "to_y": 0, "points": "128,80 256,160"});
        super::normalize_args(&mut args, (1280, 800));
        assert_eq!(args["x"], json!(500.0));
        assert_eq!(args["y"], json!(500.0));
        assert_eq!(args["to_x"], json!(1000.0));
        assert_eq!(args["points"], json!("100.0,100.0 200.0,200.0"));
    }

    use super::*;

    #[test]
    fn resamples_16k_to_24k() {
        let mut resampler = Resampler::default();
        let packet: Vec<u8> = (0..960i16).flat_map(|i| (i * 10).to_le_bytes()).collect();
        let mut total = 0;
        for _ in 0..10 {
            total += resampler.push(&packet).len() / 2;
        }
        // 9600 samples at 16 kHz ≈ 14400 at 24 kHz (minus the held-back tail).
        assert!((14390..=14400).contains(&total), "{total}");
    }

    #[test]
    fn translates_tool_flow() {
        let mut link = Link::default();
        assert!(
            link.outgoing(&json!({"realtimeInput": {"video": {"data": "AAAA"}}}))
                .is_empty()
        );
        let (call, _) = link
            .incoming(&json!({"type": "response.function_call_arguments.done",
                "call_id": "c1", "name": "desktop", "arguments": "{\"action\":\"click\",\"label\":\"7\"}"}))
            .unwrap();
        assert_eq!(call["toolCall"]["functionCalls"][0]["args"]["label"], "7");
        let (done, _) = link
            .incoming(&json!({"type": "response.done", "response": {"status": "completed", "usage": {"total_tokens": 42}}}))
            .unwrap();
        assert_eq!(done["usageMetadata"]["totalTokenCount"], 42);
        let out = link.outgoing(&json!({"toolResponse": {"functionResponses": [
            {"id": "c1", "name": "desktop", "response": {"ok": true}}]}}));
        let kinds: Vec<&str> = out
            .iter()
            .map(|e| {
                e["item"]["type"]
                    .as_str()
                    .unwrap_or(e["type"].as_str().unwrap())
            })
            .collect();
        assert_eq!(
            kinds,
            ["message", "function_call_output", "response.create"]
        );
        // A response is still running: the next response.create waits for response.done.
        let queued = link.outgoing(&json!({"realtimeInput": {"text": "tiếp"}}));
        assert_eq!(queued.len(), 1); // the text item only; the screenshot was already sent
        let (_, immediate) = link
            .incoming(&json!({"type": "response.done", "response": {"status": "completed"}}))
            .unwrap();
        assert_eq!(immediate[0]["type"], "response.create");
    }

    #[test]
    fn lowercases_schema_types() {
        let setup = json!({"setup": {"tools": [{"functionDeclarations": [{
            "name": "desktop", "description": "d",
            "parameters": {"type": "OBJECT", "properties": {"x": {"type": "INTEGER"}}}
        }]}]}});
        let update = session_update("i", &setup);
        assert_eq!(
            update["session"]["tools"][0]["parameters"]["type"],
            "object"
        );
        assert_eq!(
            update["session"]["tools"][0]["parameters"]["properties"]["x"]["type"],
            "integer"
        );
    }
}
