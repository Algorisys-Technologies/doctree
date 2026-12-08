//! OpenAI, through the Responses API (its newest models call tools only there).
//!
//! Nothing is stored at OpenAI (`store: false`): each round sends the whole
//! conversation, and reasoning comes back encrypted so it can go with it.

use serde_json::{Value, json};

use super::{Effort, Message, Outcome, Parser, Request, Stop, ToolCall, parse_input};

pub(super) fn request(
    http: &reqwest::Client,
    base_url: &str,
    key: &str,
    model: &str,
    req: &Request<'_>,
) -> reqwest::RequestBuilder {
    let mut input: Vec<Value> = Vec::new();
    for m in req.messages {
        match m {
            Message::User(text) => input.push(json!({"role": "user", "content": text})),
            Message::Assistant(text) => input.push(json!({"role": "assistant", "content": text})),
            Message::Reply(items) => input.extend(items.iter().cloned()),
            Message::Results(results) => input.extend(results.iter().map(|r| {
                json!({
                    "type": "function_call_output",
                    "call_id": r.call.id,
                    "output": r.content,
                })
            })),
        }
    }
    let mut body = json!({
        "model": model,
        "instructions": req.system,
        "input": input,
        "stream": true,
        "store": false,
        "include": ["reasoning.encrypted_content"],
        "max_output_tokens": req.max_tokens,
        "reasoning": { "effort": match req.effort { Effort::Low => "low", Effort::Medium => "medium" } },
    });
    if !req.tools.is_empty() {
        body["tools"] = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.schema,
                })
            })
            .collect();
    }
    http.post(format!("{base_url}/v1/responses"))
        .bearer_auth(key)
        .json(&body)
}

#[derive(Default)]
pub(super) struct Events {
    /// The response's output items, from `response.completed` (or as each finished).
    items: Vec<Value>,
    /// From `response.completed`: replaces `items`, which may have missed some.
    completed: Option<Vec<Value>>,
    incomplete: Option<String>,
    failed: bool,
    done: bool,
}

impl Parser for Events {
    fn event(&mut self, data: &str) -> Vec<String> {
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Vec::new();
        };
        match v["type"].as_str() {
            Some("response.output_text.delta") => {
                return v["delta"].as_str().map(str::to_owned).into_iter().collect();
            }
            Some("response.output_item.done") => self.items.push(v["item"].clone()),
            Some("response.completed") => {
                self.completed = v["response"]["output"].as_array().cloned();
                self.done = true;
            }
            Some("response.incomplete") => {
                self.completed = v["response"]["output"].as_array().cloned();
                self.incomplete = Some(
                    v["response"]["incomplete_details"]["reason"]
                        .as_str()
                        .unwrap_or("unknown")
                        .into(),
                );
                self.done = true;
            }
            Some("response.failed") | Some("error") => {
                tracing::warn!(
                    "AI stream error: {}",
                    if v["error"].is_null() {
                        &v["response"]["error"]
                    } else {
                        &v["error"]
                    }
                );
                self.failed = true;
                self.done = true;
            }
            _ => {}
        }
        Vec::new()
    }

    fn end(&mut self) -> bool {
        self.done && !self.failed
    }

    fn finished(&self) -> bool {
        self.done
    }

    fn outcome(self: Box<Self>) -> Option<Outcome> {
        let items = self.completed.unwrap_or(self.items);
        let calls: Vec<ToolCall> = items
            .iter()
            .filter(|i| i["type"] == "function_call")
            .map(|i| ToolCall {
                id: i["call_id"].as_str().unwrap_or_default().into(),
                name: i["name"].as_str().unwrap_or_default().into(),
                input: parse_input(i["arguments"].as_str().unwrap_or("")),
            })
            .collect();
        let refused = items.iter().any(|i| {
            i["content"]
                .as_array()
                .is_some_and(|c| c.iter().any(|p| p["type"] == "refusal"))
        });
        let stop = match self.incomplete.as_deref() {
            Some("max_output_tokens") => Stop::MaxTokens,
            Some("content_filter") => Stop::Refused,
            _ if refused => Stop::Refused,
            _ if !calls.is_empty() => Stop::ToolCalls,
            _ => Stop::End,
        };
        // Sent back as input next round. Ids of items not stored at OpenAI
        // would point at nothing, so they go; reasoning keeps its own (its
        // encrypted content is what counts).
        let reply = items
            .into_iter()
            .map(|mut i| {
                if i["type"] != "reasoning"
                    && let Some(o) = i.as_object_mut()
                {
                    o.remove("id");
                }
                i
            })
            .collect();
        Some(Outcome { stop, calls, reply })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{body, run};
    use super::super::*;
    use serde_json::json;

    #[test]
    fn streams_text_and_ends() {
        let events = "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{}}\n\n\
event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Bon\"}\n\n\
event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"jour\"}\n\n\
event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Bonjour\"}]}]}}\n\n";
        for size in [1, 9, events.len()] {
            let (text, outcome) = run(Provider::OpenAi, events, size);
            assert_eq!(text, "Bonjour");
            let outcome = outcome.unwrap();
            assert_eq!(outcome.stop, Stop::End);
            assert!(outcome.reply[0].get("id").is_none());
        }
    }

    #[test]
    fn reads_function_calls_and_keeps_reasoning() {
        let events = "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"encrypted_content\":\"abc\",\"summary\":[]}}\n\n\
data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"reasoning\",\"id\":\"rs_1\",\"encrypted_content\":\"abc\",\"summary\":[]},{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"search_pages\",\"arguments\":\"{\\\"query\\\":\\\"budget\\\"}\"}]}}\n\n";
        let (_, outcome) = run(Provider::OpenAi, events, 7);
        let outcome = outcome.unwrap();
        assert_eq!(outcome.stop, Stop::ToolCalls);
        assert_eq!(
            outcome.calls,
            [ToolCall {
                id: "call_1".into(),
                name: "search_pages".into(),
                input: json!({"query": "budget"})
            }]
        );
        assert_eq!(outcome.reply[0]["id"], "rs_1");
        assert!(outcome.reply[1].get("id").is_none());
    }

    #[test]
    fn a_cut_answer_and_a_failure() {
        let cut = "data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"},\"output\":[]}}\n\n";
        assert_eq!(
            run(Provider::OpenAi, cut, 4).1.unwrap().stop,
            Stop::MaxTokens
        );
        let failed = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"server_error\"}}}\n\n";
        assert!(run(Provider::OpenAi, failed, 4).1.is_none());
        // A stream that stops without saying it is done is broken off.
        let open = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi\"}\n\n";
        assert!(run(Provider::OpenAi, open, 4).1.is_none());
    }

    #[test]
    fn the_request() {
        let call = ToolCall {
            id: "call_1".into(),
            name: "read_page".into(),
            input: json!({}),
        };
        let tools = [Tool {
            name: "read_page",
            description: "d",
            schema: json!({"type": "object"}),
        }];
        let messages = [
            Message::User("Hi".into()),
            Message::Reply(vec![json!({"type": "function_call", "call_id": "call_1"})]),
            Message::Results(vec![ToolResult {
                call,
                content: "text".into(),
            }]),
        ];
        let b = body(
            Provider::OpenAi,
            &Request {
                system: "S",
                messages: &messages,
                tools: &tools,
                effort: Effort::Medium,
                max_tokens: 100,
            },
        );
        assert_eq!(b["instructions"], "S");
        assert_eq!(b["store"], false);
        assert_eq!(b["input"][0], json!({"role": "user", "content": "Hi"}));
        assert_eq!(b["input"][1]["type"], "function_call");
        assert_eq!(
            b["input"][2],
            json!({"type": "function_call_output", "call_id": "call_1", "output": "text"})
        );
        assert_eq!(b["tools"][0]["type"], "function");
        assert_eq!(b["tools"][0]["parameters"], json!({"type": "object"}));
        assert_eq!(b["reasoning"]["effort"], "medium");
    }
}
