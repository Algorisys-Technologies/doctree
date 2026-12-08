//! Gemini, through the Gemini API's `streamGenerateContent`.
//!
//! The model's parts are sent back exactly as they came: Gemini 3 and later
//! put a `thoughtSignature` on the first function call of a step and refuse
//! the next request without it.

use serde_json::{Value, json};

use super::{Effort, Message, Outcome, Parser, Request, Stop, ToolCall, parse_input};

/// The id given to a function call that came without one (older models): not sent back.
const LOCAL_ID: &str = "local:";

pub(super) fn request(
    http: &reqwest::Client,
    base_url: &str,
    key: &str,
    model: &str,
    req: &Request<'_>,
) -> reqwest::RequestBuilder {
    let contents: Vec<Value> = req
        .messages
        .iter()
        .map(|m| match m {
            Message::User(text) => json!({"role": "user", "parts": [{"text": text}]}),
            Message::Assistant(text) => json!({"role": "model", "parts": [{"text": text}]}),
            Message::Reply(parts) => json!({"role": "model", "parts": parts}),
            // All the answers of a step together, in the order of the calls.
            Message::Results(results) => json!({
                "role": "user",
                "parts": results.iter().map(|r| {
                    let mut answer = json!({
                        "name": r.call.name,
                        "response": { "result": r.content },
                    });
                    if !r.call.id.starts_with(LOCAL_ID) {
                        answer["id"] = json!(r.call.id);
                    }
                    json!({ "functionResponse": answer })
                }).collect::<Vec<_>>(),
            }),
        })
        .collect();
    let mut config = json!({ "maxOutputTokens": req.max_tokens });
    // Thinking levels exist from Gemini 3 on; older models refuse the field.
    if ["gemini-3", "gemini-4", "gemini-5"]
        .iter()
        .any(|p| model.starts_with(p))
    {
        config["thinkingConfig"] = json!({
            "thinkingLevel": match req.effort { Effort::Low => "LOW", Effort::Medium => "MEDIUM" },
        });
    }
    let mut body = json!({
        "systemInstruction": { "parts": [{ "text": req.system }] },
        "contents": contents,
        "generationConfig": config,
    });
    if !req.tools.is_empty() {
        body["tools"] = json!([{
            "functionDeclarations": req.tools.iter().map(|t| json!({
                "name": t.name,
                "description": t.description,
                "parameters": t.schema,
            })).collect::<Vec<_>>(),
        }]);
    }
    http.post(format!(
        "{base_url}/v1beta/models/{model}:streamGenerateContent?alt=sse"
    ))
    .header("x-goog-api-key", key)
    .json(&body)
}

#[derive(Default)]
pub(super) struct Events {
    parts: Vec<Value>,
    finish: Option<String>,
    blocked: bool,
    failed: bool,
}

impl Parser for Events {
    fn event(&mut self, data: &str) -> Vec<String> {
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Vec::new();
        };
        if !v["error"].is_null() {
            tracing::warn!("AI stream error: {}", v["error"]);
            self.failed = true;
            return Vec::new();
        }
        if v["promptFeedback"]["blockReason"].is_string() {
            self.blocked = true;
        }
        let candidate = &v["candidates"][0];
        let mut out = Vec::new();
        for part in candidate["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if part["thought"] != true
                && let Some(t) = part["text"].as_str()
            {
                out.push(t.to_owned());
            }
            self.parts.push(part.clone());
        }
        if let Some(r) = candidate["finishReason"].as_str() {
            self.finish = Some(r.to_owned());
        }
        out
    }

    /// Gemini has no closing event: the answer is whole if it said why it finished.
    fn end(&mut self) -> bool {
        !self.failed && (self.finish.is_some() || self.blocked)
    }

    fn finished(&self) -> bool {
        self.failed
    }

    fn outcome(self: Box<Self>) -> Option<Outcome> {
        let calls: Vec<ToolCall> = self
            .parts
            .iter()
            .filter_map(|p| p.get("functionCall"))
            .enumerate()
            .map(|(i, c)| ToolCall {
                id: c["id"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{LOCAL_ID}{i}")),
                name: c["name"].as_str().unwrap_or_default().into(),
                input: match &c["args"] {
                    Value::Object(_) => c["args"].clone(),
                    Value::String(s) => parse_input(s),
                    _ => json!({}),
                },
            })
            .collect();
        let stop = match self.finish.as_deref() {
            _ if self.blocked => Stop::Refused,
            Some("MAX_TOKENS") => Stop::MaxTokens,
            Some(
                "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" | "LANGUAGE",
            ) => Stop::Refused,
            _ if !calls.is_empty() => Stop::ToolCalls,
            _ => Stop::End,
        };
        Some(Outcome {
            stop,
            calls,
            reply: self.parts,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{body, run};
    use super::super::*;
    use serde_json::json;

    #[test]
    fn streams_text_but_not_thoughts() {
        let events = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"planning\",\"thought\":true}]}}]}\r\n\r\n\
data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hal\"}]}}]}\r\n\r\n\
data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"lo\"}]},\"finishReason\":\"STOP\"}]}\r\n\r\n";
        for size in [1, 11, events.len()] {
            let (text, outcome) = run(Provider::Gemini, events, size);
            assert_eq!(text, "Hallo");
            let outcome = outcome.unwrap();
            assert_eq!(outcome.stop, Stop::End);
            assert_eq!(outcome.reply.len(), 3);
        }
    }

    #[test]
    fn function_calls_keep_their_signature() {
        let events = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"functionCall\":{\"name\":\"search_pages\",\"args\":{\"query\":\"budget\"}},\"thoughtSignature\":\"SIG\"},{\"functionCall\":{\"name\":\"read_page\",\"args\":{\"page_id\":\"x\"},\"id\":\"c2\"}}]},\"finishReason\":\"STOP\"}]}\n\n";
        let (_, outcome) = run(Provider::Gemini, events, 13);
        let outcome = outcome.unwrap();
        assert_eq!(outcome.stop, Stop::ToolCalls);
        assert_eq!(outcome.calls[0].input, json!({"query": "budget"}));
        assert_eq!(outcome.calls[1].id, "c2");
        assert_eq!(outcome.reply[0]["thoughtSignature"], "SIG");

        let results: Vec<ToolResult> = outcome
            .calls
            .iter()
            .map(|c| ToolResult {
                call: c.clone(),
                content: "found".into(),
            })
            .collect();
        let messages = [
            Message::User("Q".into()),
            Message::Reply(outcome.reply),
            Message::Results(results),
        ];
        let b = body(
            Provider::Gemini,
            &Request {
                system: "S",
                messages: &messages,
                tools: &[],
                effort: Effort::Low,
                max_tokens: 100,
            },
        );
        assert_eq!(b["contents"][1]["role"], "model");
        assert_eq!(b["contents"][1]["parts"][0]["thoughtSignature"], "SIG");
        let answers = &b["contents"][2]["parts"];
        assert_eq!(
            answers[0],
            json!({"functionResponse": {"name": "search_pages", "response": {"result": "found"}}})
        );
        assert_eq!(answers[1]["functionResponse"]["id"], "c2");
        assert_eq!(b["systemInstruction"]["parts"][0]["text"], "S");
        // "m" is not a Gemini 3+ name: no thinking level.
        assert!(b["generationConfig"].get("thinkingConfig").is_none());
        assert!(b.get("tools").is_none());
    }

    #[test]
    fn cut_blocked_and_broken() {
        let cut = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"a\"}]},\"finishReason\":\"MAX_TOKENS\"}]}\n\n";
        assert_eq!(
            run(Provider::Gemini, cut, 5).1.unwrap().stop,
            Stop::MaxTokens
        );
        let blocked = "data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"}}\n\n";
        assert_eq!(
            run(Provider::Gemini, blocked, 5).1.unwrap().stop,
            Stop::Refused
        );
        let open = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"a\"}]}}]}\n\n";
        assert!(run(Provider::Gemini, open, 5).1.is_none());
    }
}
