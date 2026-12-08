//! One way to talk to a language model, whichever provider runs it: Claude
//! (Anthropic), OpenAI or Gemini.
//!
//! The writer actions and "Ask your workspace" describe a turn with the types
//! here; each provider module turns that into its own HTTP request and reads
//! its own stream of server-sent events back into text and tool calls. A
//! provider's own reply is kept as it came (`Message::Reply`) and sent back
//! unchanged in the next round, so what only that provider understands
//! (Claude's thinking blocks, Gemini's thought signatures, OpenAI's reasoning
//! items) survives a tool round.

mod anthropic;
mod gemini;
mod openai;
mod sse;

use std::collections::VecDeque;
use std::time::Duration;

use axum::http::StatusCode;
use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ApiError;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Anthropic,
    OpenAi,
    Gemini,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::Anthropic, Provider::OpenAi, Provider::Gemini];

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "anthropic" | "claude" => Some(Self::Anthropic),
            "openai" => Some(Self::OpenAi),
            "gemini" | "google" => Some(Self::Gemini),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::Gemini => "gemini",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Self::Anthropic => "claude-opus-5-5",
            Self::OpenAi => "gpt-6.2-sol",
            Self::Gemini => "gemini-4-hydrogen",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::Anthropic => "https://api.anthropic.com",
            Self::OpenAi => "https://api.openai.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
        }
    }

    /// The environment variables for the key and the API's address.
    pub fn env_names(self) -> (&'static str, &'static str) {
        match self {
            Self::Anthropic => ("ANTHROPIC_API_KEY", "ANTHROPIC_BASE_URL"),
            Self::OpenAi => ("OPENAI_API_KEY", "OPENAI_BASE_URL"),
            Self::Gemini => ("GEMINI_API_KEY", "GEMINI_BASE_URL"),
        }
    }
}

/// A tool the model may call. `schema` is a JSON Schema object.
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: Value,
}

/// How hard the model should think: quick edits, or questions over pages.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Effort {
    Low,
    Medium,
}

#[derive(Clone, Debug)]
pub enum Message {
    User(String),
    /// An earlier answer, as text (a conversation the app sends back).
    Assistant(String),
    /// The provider's own output for a turn, as it came: only for the same provider.
    Reply(Vec<Value>),
    /// What the tools said, in answer to the calls of the `Reply` before.
    Results(Vec<ToolResult>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The arguments, an object (`{"__invalid": text}` when they did not parse).
    pub input: Value,
}

#[derive(Clone, Debug)]
pub struct ToolResult {
    pub call: ToolCall,
    pub content: String,
}

pub struct Request<'a> {
    pub system: &'a str,
    pub messages: &'a [Message],
    /// Empty: the model must answer.
    pub tools: &'a [Tool],
    pub effort: Effort,
    pub max_tokens: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stop {
    /// The answer is complete.
    End,
    /// The model wants the tools run (see `Outcome::calls`).
    ToolCalls,
    /// Cut off by the length limit.
    MaxTokens,
    /// A safety check declined it.
    Refused,
}

#[derive(Debug)]
pub struct Outcome {
    pub stop: Stop,
    pub calls: Vec<ToolCall>,
    /// The turn as the provider gave it: send back as `Message::Reply`.
    pub reply: Vec<Value>,
}

/// Reads one provider's events. `event` is the `data` of one server-sent event.
trait Parser: Send {
    /// The text the event adds to the answer.
    fn event(&mut self, data: &str) -> Vec<String>;
    /// The stream closed: true if the answer was complete.
    fn end(&mut self) -> bool;
    /// Whether the provider said it is finished (no need to wait for the close).
    fn finished(&self) -> bool;
    fn outcome(self: Box<Self>) -> Option<Outcome>;
}

/// How the server reaches one model, with one key.
pub struct Llm {
    pub provider: Provider,
    pub model: String,
    key: String,
    base_url: String,
    http: reqwest::Client,
}

impl std::fmt::Debug for Llm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Llm")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl Llm {
    pub fn new(provider: Provider, key: String, model: String, base_url: String) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            // A whole answer; streaming keeps the connection busy meanwhile.
            .timeout(Duration::from_secs(300))
            .build()
            .expect("an HTTP client");
        Self {
            provider,
            model,
            key,
            base_url: base_url.trim_end_matches('/').into(),
            http,
        }
    }

    /// The server's own model, from the environment, or `None` (AI off).
    ///
    /// `DOCTREE_AI_PROVIDER` picks the provider (`anthropic`, `openai`,
    /// `gemini`); without it, the first whose key is set. Each provider's key
    /// and address come from its own variables (`Provider::env_names`), and
    /// `DOCTREE_AI_MODEL` overrides the model.
    pub fn from_env() -> anyhow::Result<Option<Self>> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let provider = match var("DOCTREE_AI_PROVIDER") {
            Some(p) => Some(Provider::parse(&p).ok_or_else(|| {
                anyhow::anyhow!("DOCTREE_AI_PROVIDER must be anthropic, openai or gemini")
            })?),
            None => Provider::ALL
                .into_iter()
                .find(|p| var(p.env_names().0).is_some()),
        };
        let Some(provider) = provider else {
            return Ok(None);
        };
        let (key_var, url_var) = provider.env_names();
        let Some(key) = var(key_var) else {
            anyhow::bail!(
                "DOCTREE_AI_PROVIDER is {} but {key_var} is not set",
                provider.as_str()
            );
        };
        let model = var("DOCTREE_AI_MODEL").unwrap_or_else(|| provider.default_model().into());
        let base_url = var(url_var).unwrap_or_else(|| provider.default_base_url().into());
        Ok(Some(Self::new(provider, key, model, base_url)))
    }

    /// Start a turn; the reply streams in through `Reply::next`.
    pub async fn stream(&self, req: &Request<'_>) -> Result<Reply, ApiError> {
        let (builder, parser): (reqwest::RequestBuilder, Box<dyn Parser>) = match self.provider {
            Provider::Anthropic => (
                anthropic::request(&self.http, &self.base_url, &self.key, &self.model, req),
                Box::<anthropic::Events>::default(),
            ),
            Provider::OpenAi => (
                openai::request(&self.http, &self.base_url, &self.key, &self.model, req),
                Box::<openai::Events>::default(),
            ),
            Provider::Gemini => (
                gemini::request(&self.http, &self.base_url, &self.key, &self.model, req),
                Box::<gemini::Events>::default(),
            ),
        };
        let upstream = builder.send().await.map_err(|e| {
            tracing::warn!("AI request failed: {e}");
            unreachable_ai()
        })?;
        if !upstream.status().is_success() {
            let status = upstream.status();
            let body = upstream.text().await.unwrap_or_default();
            tracing::warn!(
                "AI ({}) answered {status}: {}",
                self.provider.as_str(),
                body.chars().take(500).collect::<String>()
            );
            return Err(refused_by_provider(status, &body));
        }
        Ok(Reply {
            bytes: upstream.bytes_stream().boxed(),
            sse: sse::Splitter::default(),
            parser: Some(parser),
            queue: VecDeque::new(),
            closed: false,
            complete: false,
        })
    }
}

/// A turn's answer, as it streams in.
pub struct Reply {
    bytes: BoxStream<'static, reqwest::Result<Bytes>>,
    sse: sse::Splitter,
    parser: Option<Box<dyn Parser>>,
    queue: VecDeque<String>,
    closed: bool,
    complete: bool,
}

impl Reply {
    /// The next piece of the answer's text; `None` once the turn is over.
    pub async fn next(&mut self) -> Option<String> {
        loop {
            if let Some(text) = self.queue.pop_front() {
                return Some(text);
            }
            if self.closed {
                return None;
            }
            let parser = self.parser.as_mut()?;
            if parser.finished() {
                self.complete = parser.end();
                self.closed = true;
                continue;
            }
            match self.bytes.next().await {
                Some(Ok(chunk)) => {
                    for data in self.sse.push(&chunk) {
                        self.queue.extend(parser.event(&data));
                    }
                }
                Some(Err(e)) => {
                    tracing::warn!("AI stream broke: {e}");
                    self.closed = true;
                }
                None => {
                    for data in self.sse.finish() {
                        self.queue.extend(parser.event(&data));
                    }
                    self.complete = parser.end();
                    self.closed = true;
                }
            }
        }
    }

    /// How the turn ended, once `next` has given `None`; `None` if it broke off.
    pub fn outcome(mut self) -> Option<Outcome> {
        if !self.complete {
            return None;
        }
        self.parser.take()?.outcome()
    }
}

fn unreachable_ai() -> ApiError {
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "ai_unreachable",
        "Could not reach the AI: try again later.",
    )
}

/// What to tell the app when the provider turns a request down.
fn refused_by_provider(status: StatusCode, body: &str) -> ApiError {
    // Gemini answers a bad key with 400 and this reason.
    let bad_key = status == StatusCode::BAD_REQUEST && body.contains("API_KEY_INVALID");
    match if bad_key { 401 } else { status.as_u16() } {
        429 | 503 | 529 => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "ai_busy",
            "The AI is busy: try again in a moment.",
        ),
        401 | 403 => ApiError::new(
            StatusCode::BAD_GATEWAY,
            "ai_key",
            "The AI provider turned down the API key: check the workspace's AI settings.",
        ),
        404 => ApiError::new(
            StatusCode::BAD_GATEWAY,
            "ai_model",
            "The AI provider does not know this model: check the workspace's AI settings.",
        ),
        _ => unreachable_ai(),
    }
}

/// Parse a tool call's arguments; unreadable ones stay an object the tool turns down.
fn parse_input(json: &str) -> Value {
    if json.trim().is_empty() {
        return Value::Object(Default::default());
    }
    serde_json::from_str::<Value>(json)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| serde_json::json!({ "__invalid": json }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_refusals_get_their_own_messages() {
        let code = |status: u16, body: &str| {
            refused_by_provider(StatusCode::from_u16(status).unwrap(), body).code
        };
        assert_eq!(code(401, ""), "ai_key");
        assert_eq!(
            code(
                400,
                r#"{"error":{"details":[{"reason":"API_KEY_INVALID"}]}}"#
            ),
            "ai_key"
        );
        assert_eq!(code(404, ""), "ai_model");
        assert_eq!(code(529, ""), "ai_busy");
        assert_eq!(code(400, "{}"), "ai_unreachable");
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! Feed a parser events and see what comes out, without HTTP.
    use super::*;

    pub fn run(provider: Provider, body: &str, chunk: usize) -> (String, Option<Outcome>) {
        let mut parser: Box<dyn Parser> = match provider {
            Provider::Anthropic => Box::<anthropic::Events>::default(),
            Provider::OpenAi => Box::<openai::Events>::default(),
            Provider::Gemini => Box::<gemini::Events>::default(),
        };
        let mut sse = sse::Splitter::default();
        let mut text = String::new();
        for c in body.as_bytes().chunks(chunk) {
            for data in sse.push(c) {
                text.extend(parser.event(&data));
            }
        }
        for data in sse.finish() {
            text.extend(parser.event(&data));
        }
        let complete = parser.end();
        (text, if complete { parser.outcome() } else { None })
    }

    pub fn body(provider: Provider, req: &Request<'_>) -> Value {
        let http = reqwest::Client::new();
        let built = match provider {
            Provider::Anthropic => anthropic::request(&http, "http://x", "k", "m", req),
            Provider::OpenAi => openai::request(&http, "http://x", "k", "m", req),
            Provider::Gemini => gemini::request(&http, "http://x", "k", "m", req),
        }
        .build()
        .unwrap();
        serde_json::from_slice(built.body().unwrap().as_bytes().unwrap()).unwrap()
    }
}
