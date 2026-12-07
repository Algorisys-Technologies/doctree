//! Writer actions with Claude: improve, shorten, continue… a piece of a page.
//!
//! The server holds the API key (`ANTHROPIC_API_KEY`); without one, AI is off
//! and the app hides it. Calls go to the Messages API over plain HTTP (there
//! is no Rust SDK) and stream back to the app as plain text.

use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use bytes::Bytes;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};

const DEFAULT_MODEL: &str = "claude-opus-5-5";
const API_VERSION: &str = "2026-10-21";
/// Text sent with one request, in characters: a long page, not a book.
const MAX_INPUT_CHARS: usize = 60_000;
const MAX_INSTRUCTION_CHARS: usize = 2_000;
pub(crate) const REQUESTS_PER_HOUR: usize = 120;

/// How the server reaches Claude, or `None` when AI is off.
pub struct Ai {
    key: String,
    pub(crate) model: String,
    base_url: String,
    http: reqwest::Client,
}

impl Ai {
    /// From `ANTHROPIC_API_KEY`, and optionally `DOCTREE_AI_MODEL` and
    /// `ANTHROPIC_BASE_URL`. `None` (AI off) without a key.
    pub fn from_env() -> Option<Self> {
        let key = std::env::var("ANTHROPIC_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())?;
        let model = std::env::var("DOCTREE_AI_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into());
        let base_url = std::env::var("ANTHROPIC_BASE_URL")
            .unwrap_or_else(|_| "https://api.anthropic.com".into());
        Some(Self::new(key, model, base_url))
    }

    pub fn new(key: String, model: String, base_url: String) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            // A whole answer; streaming keeps the connection busy meanwhile.
            .timeout(Duration::from_secs(300))
            .build()
            .expect("an HTTP client");
        Self {
            key,
            model,
            base_url: base_url.trim_end_matches('/').into(),
            http,
        }
    }
}

impl Ai {
    /// Send a Messages API request; the response, once Claude has accepted it.
    pub(crate) async fn send(&self, body: &Value) -> Result<reqwest::Response, ApiError> {
        let upstream = self
            .http
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", &self.key)
            .header("anthropic-version", API_VERSION)
            .header("anthropic-beta", "server-side-fallback-2026-07-01")
            .json(body)
            .send()
            .await
            .map_err(|e| {
                tracing::warn!("AI request failed: {e}");
                unreachable_ai()
            })?;
        if !upstream.status().is_success() {
            let status = upstream.status();
            let body = upstream.text().await.unwrap_or_default();
            tracing::warn!(
                "AI answered {status}: {}",
                body.chars().take(500).collect::<String>()
            );
            return Err(
                if status == StatusCode::TOO_MANY_REQUESTS || status.as_u16() == 529 {
                    ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "ai_busy",
                        "The AI is busy: try again in a moment.",
                    )
                } else {
                    unreachable_ai()
                },
            );
        }
        Ok(upstream)
    }
}

#[derive(Serialize)]
pub struct AiStatus {
    enabled: bool,
}

/// `GET /api/ai`: whether this server offers AI.
pub async fn status(State(state): State<AppState>) -> Json<AiStatus> {
    Json(AiStatus {
        enabled: state.ai.is_some(),
    })
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Improve,
    Fix,
    Shorter,
    Longer,
    Simplify,
    Summarize,
    Continue,
    /// Whatever `instruction` asks.
    Custom,
}

impl Action {
    fn task(self) -> &'static str {
        match self {
            Action::Improve => {
                "Improve the writing of the text: clearer, better flow, same meaning, same language, roughly the same length."
            }
            Action::Fix => {
                "Fix spelling, grammar and punctuation in the text. Change nothing else."
            }
            Action::Shorter => "Make the text shorter, keeping every important point.",
            Action::Longer => {
                "Make the text longer, adding useful detail that fits what it says. Do not invent facts, names or figures."
            }
            Action::Simplify => "Rewrite the text in plain, simple words and short sentences.",
            Action::Summarize => "Summarize the text in a few short bullet points.",
            Action::Continue => {
                "Continue writing from where the text ends, in the same voice, for a paragraph or two. Give only the new text."
            }
            Action::Custom => "Do what the instruction asks with the text.",
        }
    }
}

#[derive(Deserialize)]
pub struct WriteRequest {
    action: Action,
    /// The text to work on: the selection, or the page so far for `continue`.
    text: String,
    /// For `custom`: what to do.
    #[serde(default)]
    instruction: String,
}

const SYSTEM: &str = "You are a writing assistant inside Doctree, a notes and documents app. \
The user gives you a task and a piece of their own page between <text> tags. \
Answer with the resulting text only: no preamble, no explanations, no quotes around it, no <text> tags. \
Write in the language of the text. Use Markdown only where the text already has structure \
(headings, lists) or the task asks for it (bullet points).";

/// The Messages API request for a writer action.
fn request_body(model: &str, req: &WriteRequest) -> Value {
    let mut task = req.action.task().to_string();
    if req.action == Action::Custom {
        task.push_str("\n\nInstruction: ");
        task.push_str(req.instruction.trim());
    }
    json!({
        "model": model,
        "max_tokens": 16000,
        "stream": true,
        "system": SYSTEM,
        // Short, everyday edits: low effort keeps them quick.
        "output_config": { "effort": "low" },
        // A request a safety check declines is retried on a model chosen for it.
        "fallbacks": "default",
        "messages": [{
            "role": "user",
            "content": format!("{task}\n\n<text>\n{}\n</text>", req.text),
        }],
    })
}

/// `POST /api/workspaces/{id}/ai/write`: the answer, streamed as plain text.
pub async fn write(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    Json(req): Json<WriteRequest>,
) -> ApiResult<Response> {
    let Some(ai) = state.ai.clone() else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "ai_off",
            "AI is not set up on this server.",
        ));
    };
    crate::guests::require_member(&state, workspace, user).await?;
    if req.text.trim().is_empty() {
        return Err(ApiError::bad_request(
            "empty",
            "There is no text to work on.",
        ));
    }
    if req.text.chars().count() > MAX_INPUT_CHARS {
        return Err(ApiError::bad_request(
            "too_long",
            "That is too much text at once: pick a part of it.",
        ));
    }
    if req.action == Action::Custom
        && (req.instruction.trim().is_empty()
            || req.instruction.chars().count() > MAX_INSTRUCTION_CHARS)
    {
        return Err(ApiError::bad_request(
            "instruction",
            "Say what to do, in a sentence or two.",
        ));
    }
    if !state.limits.allow(
        &format!("ai:{user}"),
        REQUESTS_PER_HOUR,
        Duration::from_secs(3600),
    ) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "That is a lot of AI for one hour: try again later.",
        ));
    }

    let upstream = ai.send(&request_body(&ai.model, &req)).await?;

    // Server-sent events in, the text deltas out.
    let mut events = upstream.bytes_stream();
    let text = async_stream(move |tx| async move {
        let mut parser = SseText::default();
        while let Some(chunk) = events.next().await {
            let Ok(chunk) = chunk else { break };
            for piece in parser.push(&chunk) {
                if tx.send(Ok(Bytes::from(piece))).await.is_err() {
                    return; // The app went away.
                }
            }
            if parser.done {
                break;
            }
        }
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(text))
        .map_err(ApiError::internal)
}

fn unreachable_ai() -> ApiError {
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "ai_unreachable",
        "Could not reach the AI: try again later.",
    )
}

/// A stream fed by a task: what the task sends, until it ends.
pub(crate) fn async_stream<F, Fut>(
    f: F,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>>
where
    F: FnOnce(tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    tokio::spawn(f(tx));
    futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx))
}

/// Reads the Messages API's server-sent events: hands out the text as it
/// comes, and rebuilds the whole message (`blocks`, tool calls included).
#[derive(Default)]
pub struct SseText {
    buf: Vec<u8>,
    /// The message's content blocks so far, as the API would return them.
    pub blocks: Vec<Value>,
    /// The JSON of a tool call's input, as it streams in, by block index.
    partial: std::collections::HashMap<usize, String>,
    /// The stream ended with an error event.
    pub failed: bool,
    /// The answer is complete (or failed): nothing more will come.
    pub done: bool,
    /// Why it stopped, once known (`end_turn`, `max_tokens`, `refusal`…).
    pub stop_reason: Option<String>,
}

impl SseText {
    /// The text in the events completed by `chunk`.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(end) = find_event_end(&self.buf) {
            let event: Vec<u8> = self.buf.drain(..end.0 + end.1).collect();
            let event = String::from_utf8_lossy(&event[..end.0]);
            let data: String = event
                .lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .map(|d| d.strip_prefix(' ').unwrap_or(d))
                .collect::<Vec<_>>()
                .join("\n");
            let Ok(v) = serde_json::from_str::<Value>(&data) else {
                continue;
            };
            let index = v["index"].as_u64().unwrap_or(0) as usize;
            match v["type"].as_str() {
                Some("content_block_start") => {
                    let mut block = v["content_block"].clone();
                    if block["type"] == "tool_use" {
                        block["input"] = json!({});
                    }
                    if self.blocks.len() <= index {
                        self.blocks.resize(index + 1, Value::Null);
                    }
                    self.blocks[index] = block;
                }
                Some("content_block_delta") => {
                    let delta = &v["delta"];
                    let block = self.blocks.get_mut(index);
                    match delta["type"].as_str() {
                        Some("text_delta") => {
                            if let Some(t) = delta["text"].as_str() {
                                out.push(t.to_string());
                                if let Some(b) = block {
                                    let joined = format!("{}{t}", b["text"].as_str().unwrap_or(""));
                                    b["text"] = Value::String(joined);
                                }
                            }
                        }
                        Some("input_json_delta") => {
                            let piece = delta["partial_json"].as_str().unwrap_or("");
                            self.partial.entry(index).or_default().push_str(piece);
                        }
                        Some("thinking_delta") => {
                            if let (Some(b), Some(t)) = (block, delta["thinking"].as_str()) {
                                let joined = format!("{}{t}", b["thinking"].as_str().unwrap_or(""));
                                b["thinking"] = Value::String(joined);
                            }
                        }
                        Some("signature_delta") => {
                            if let Some(b) = block {
                                b["signature"] = delta["signature"].clone();
                            }
                        }
                        _ => {}
                    }
                }
                Some("content_block_stop") => {
                    if let (Some(json), Some(b)) =
                        (self.partial.remove(&index), self.blocks.get_mut(index))
                    {
                        // Unreadable input stays an object the tool will turn down.
                        b["input"] = serde_json::from_str::<Value>(&json)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({ "__invalid": json }));
                    }
                }
                Some("message_delta") => {
                    if let Some(r) = v["delta"]["stop_reason"].as_str() {
                        self.stop_reason = Some(r.to_string());
                    }
                }
                Some("message_stop") => self.done = true,
                Some("error") => {
                    tracing::warn!("AI stream error: {}", v["error"]);
                    self.failed = true;
                    self.done = true;
                }
                _ => {}
            }
        }
        out
    }
}

/// Where the first complete event ends: (its length, the separator's length).
fn find_event_end(buf: &[u8]) -> Option<(usize, usize)> {
    (0..buf.len()).find_map(|i| {
        if buf[i..].starts_with(b"\n\n") {
            Some((i, 2))
        } else if buf[i..].starts_with(b"\r\n\r\n") {
            Some((i, 4))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENTS: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{}}\n\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: ping\ndata: {\"type\":\"ping\"}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Héllo\"}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\", world\"}}\n\n\
event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n\
event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

    #[test]
    fn keeps_the_text_however_the_bytes_are_split() {
        for size in [1, 2, 7, 64, EVENTS.len()] {
            let mut p = SseText::default();
            let text: String = EVENTS
                .as_bytes()
                .chunks(size)
                .flat_map(|c| p.push(c))
                .collect();
            assert_eq!(text, "Héllo, world", "chunks of {size}");
            assert!(p.done);
            assert_eq!(p.stop_reason.as_deref(), Some("end_turn"));
        }
    }

    #[test]
    fn rebuilds_tool_calls() {
        let events = "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Let me look.\"}}\n\n\
data: {\"type\":\"content_block_stop\",\"index\":0}\n\n\
data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"search_pages\",\"input\":{}}}\n\n\
data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"query\\\": \\\"bud\"}}\n\n\
data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"get\\\"}\"}}\n\n\
data: {\"type\":\"content_block_stop\",\"index\":1}\n\n\
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n\
data: {\"type\":\"message_stop\"}\n\n";
        let mut p = SseText::default();
        let text: String = events
            .as_bytes()
            .chunks(5)
            .flat_map(|c| p.push(c))
            .collect();
        assert_eq!(text, "Let me look.");
        assert_eq!(p.stop_reason.as_deref(), Some("tool_use"));
        assert_eq!(p.blocks[0], json!({"type": "text", "text": "Let me look."}));
        assert_eq!(
            p.blocks[1],
            json!({"type": "tool_use", "id": "t1", "name": "search_pages", "input": {"query": "budget"}})
        );
    }

    #[test]
    fn stops_on_an_error_event() {
        let mut p = SseText::default();
        let out = p.push(b"event: error\r\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\"}}\r\n\r\n");
        assert!(out.is_empty());
        assert!(p.done);
    }

    #[test]
    fn custom_actions_carry_the_instruction() {
        let req = WriteRequest {
            action: Action::Custom,
            text: "Hello".into(),
            instruction: " Translate to French ".into(),
        };
        let body = request_body("m", &req);
        let content = body["messages"][0]["content"].as_str().unwrap();
        assert!(content.contains("Instruction: Translate to French\n\n<text>\nHello\n</text>"));
        assert_eq!(body["stream"], true);
        assert_eq!(body["output_config"]["effort"], "low");
        assert!(body.get("thinking").is_none());
    }
}
