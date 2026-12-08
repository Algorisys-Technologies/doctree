//! Writer actions: improve, shorten, continue… a piece of a page.
//!
//! The server holds the API key (see `llm::Llm::from_env`); without one, AI
//! is off and the app hides it. The model's answer streams back to the app as
//! plain text, whichever provider runs it (`crate::llm`).

use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::llm::{Effort, Message, Request};

/// Text sent with one request, in characters: a long page, not a book.
const MAX_INPUT_CHARS: usize = 60_000;
const MAX_INSTRUCTION_CHARS: usize = 2_000;
pub(crate) const REQUESTS_PER_HOUR: usize = 120;

#[derive(Serialize)]
pub struct AiStatus {
    enabled: bool,
    /// Which provider and model answer (`anthropic`, `openai`, `gemini`).
    provider: Option<&'static str>,
    model: Option<String>,
}

/// `GET /api/ai`: whether this server offers AI.
pub async fn status(State(state): State<AppState>) -> Json<AiStatus> {
    Json(AiStatus {
        enabled: state.ai.is_some(),
        provider: state.ai.as_ref().map(|a| a.provider.as_str()),
        model: state.ai.as_ref().map(|a| a.model.clone()),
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

/// The task and text of a writer action, as the user's message.
fn prompt(req: &WriteRequest) -> String {
    let mut task = req.action.task().to_string();
    if req.action == Action::Custom {
        task.push_str("\n\nInstruction: ");
        task.push_str(req.instruction.trim());
    }
    format!("{task}\n\n<text>\n{}\n</text>", req.text)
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

    let messages = [Message::User(prompt(&req))];
    let mut reply = ai
        .stream(&Request {
            system: SYSTEM,
            messages: &messages,
            tools: &[],
            // Short, everyday edits: low effort keeps them quick.
            effort: Effort::Low,
            max_tokens: 16_000,
        })
        .await?;
    let text = async_stream(move |tx| async move {
        while let Some(piece) = reply.next().await {
            if tx.send(Ok(Bytes::from(piece))).await.is_err() {
                return; // The app went away.
            }
        }
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(text))
        .map_err(ApiError::internal)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_actions_carry_the_instruction() {
        let req = WriteRequest {
            action: Action::Custom,
            text: "Hello".into(),
            instruction: " Translate to French ".into(),
        };
        assert!(
            prompt(&req).contains("Instruction: Translate to French\n\n<text>\nHello\n</text>")
        );
    }
}
