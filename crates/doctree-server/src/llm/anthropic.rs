//! Claude, through Anthropic's Messages API.

use serde_json::{Value, json};

use super::{Effort, Message, Outcome, Parser, Request, Stop, ToolCall, parse_input};

const API_VERSION: &str = "2026-10-21";

pub(super) fn request(
    http: &reqwest::Client,
    base_url: &str,
    key: &str,
    model: &str,
    req: &Request<'_>,
) -> reqwest::RequestBuilder {
    let messages: Vec<Value> = req
        .messages
        .iter()
        .map(|m| match m {
            Message::User(text) => json!({"role": "user", "content": text}),
            Message::Assistant(text) => json!({"role": "assistant", "content": text}),
            Message::Reply(blocks) => json!({"role": "assistant", "content": blocks}),
            Message::Results(results) => json!({
                "role": "user",
                "content": results.iter().map(|r| json!({
                    "type": "tool_result",
                    "tool_use_id": r.call.id,
                    "content": r.content,
                })).collect::<Vec<_>>(),
            }),
        })
        .collect();
    let mut body = json!({
        "model": model,
        "max_tokens": req.max_tokens,
        "stream": true,
        "system": req.system,
        "output_config": { "effort": match req.effort { Effort::Low => "low", Effort::Medium => "medium" } },
        // A request a safety check declines is retried on a model chosen for it.
        "fallbacks": "default",
        "messages": messages,
    });
    if !req.tools.is_empty() {
        body["tools"] = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.schema,
                    "eager_input_streaming": true,
                })
            })
            .collect();
    }
    http.post(format!("{base_url}/v1/messages"))
        .header("x-api-key", key)
        .header("anthropic-version", API_VERSION)
        .header("anthropic-beta", "server-side-fallback-2026-07-01")
        .json(&body)
}

/// Rebuilds the message from its events: the text as it comes, and the
/// content blocks (tool calls and thinking included) to send back.
#[derive(Default)]
pub(super) struct Events {
    blocks: Vec<Value>,
    /// The JSON of a tool call's input, as it streams in, by block index.
    partial: std::collections::HashMap<usize, String>,
    failed: bool,
    done: bool,
    stop_reason: Option<String>,
}

impl Parser for Events {
    fn event(&mut self, data: &str) -> Vec<String> {
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Vec::new();
        };
        let mut out = Vec::new();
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
                    b["input"] = parse_input(&json);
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
        out
    }

    fn end(&mut self) -> bool {
        self.done && !self.failed
    }

    fn finished(&self) -> bool {
        self.done
    }

    fn outcome(self: Box<Self>) -> Option<Outcome> {
        let blocks: Vec<Value> = self.blocks.into_iter().filter(|b| !b.is_null()).collect();
        let calls: Vec<ToolCall> = blocks
            .iter()
            .filter(|b| b["type"] == "tool_use")
            .map(|b| ToolCall {
                id: b["id"].as_str().unwrap_or_default().into(),
                name: b["name"].as_str().unwrap_or_default().into(),
                input: b["input"].clone(),
            })
            .collect();
        let stop = match self.stop_reason.as_deref() {
            Some("tool_use") if !calls.is_empty() => Stop::ToolCalls,
            Some("max_tokens") => Stop::MaxTokens,
            Some("refusal") => Stop::Refused,
            _ => Stop::End,
        };
        Some(Outcome {
            stop,
            calls,
            reply: blocks,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{body, run};
    use super::super::*;
    use serde_json::json;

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
            let (text, outcome) = run(Provider::Anthropic, EVENTS, size);
            assert_eq!(text, "Héllo, world", "chunks of {size}");
            assert_eq!(outcome.unwrap().stop, Stop::End);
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
        let (text, outcome) = run(Provider::Anthropic, events, 5);
        let outcome = outcome.unwrap();
        assert_eq!(text, "Let me look.");
        assert_eq!(outcome.stop, Stop::ToolCalls);
        assert_eq!(
            outcome.calls,
            [ToolCall {
                id: "t1".into(),
                name: "search_pages".into(),
                input: json!({"query": "budget"})
            }]
        );
        assert_eq!(
            outcome.reply[0],
            json!({"type": "text", "text": "Let me look."})
        );
    }

    #[test]
    fn an_error_event_breaks_the_turn() {
        let (text, outcome) = run(
            Provider::Anthropic,
            "event: error\r\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\"}}\r\n\r\n",
            100,
        );
        assert!(text.is_empty());
        assert!(outcome.is_none());
    }

    #[test]
    fn tool_results_go_back_as_a_user_turn() {
        let call = ToolCall {
            id: "t1".into(),
            name: "read_page".into(),
            input: json!({}),
        };
        let messages = [
            Message::User("Hi".into()),
            Message::Reply(vec![json!({"type": "tool_use", "id": "t1"})]),
            Message::Results(vec![ToolResult {
                call,
                content: "text".into(),
            }]),
        ];
        let b = body(
            Provider::Anthropic,
            &Request {
                system: "S",
                messages: &messages,
                tools: &[],
                effort: Effort::Low,
                max_tokens: 100,
            },
        );
        assert_eq!(b["messages"][1]["content"][0]["id"], "t1");
        assert_eq!(
            b["messages"][2]["content"][0],
            json!({"type": "tool_result", "tool_use_id": "t1", "content": "text"})
        );
        assert_eq!(b["output_config"]["effort"], "low");
        assert!(b.get("tools").is_none());
    }
}
