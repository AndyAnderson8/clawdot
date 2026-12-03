//! Anthropic's own Messages API (`POST /v1/messages`), used instead of its OpenAI-compatible address when the
//! language-model URL is `https://api.anthropic.com/v1` (REQ-AST-001, 002, 003).
//!
//! The OpenAI-compatible address drops the model's `thinking` blocks between the rounds of a turn, so a model whose
//! thinking is always on (Claude Opus 5.5) answers the round after a tool call without the reasoning that made the
//! call, and can take its own call for an earlier one ("you already had a timer"). The native API returns those
//! blocks with a signature, and they are sent back unchanged while the turn's calls are answered.
//!
//! Anthropic checks that a replayed thinking block's conversation is unchanged since it was made: the top-level
//! `system`, the `tools` and every message before it. So:
//! - thinking blocks are replayed only for the turn in progress (the replies after the last user message); older
//!   ones are left out, which the API allows ("a leading run, or all of them"), so trimming old history never
//!   invalidates anything;
//! - the session keeps the system prompt fixed for the length of a turn ([`crate::session`]);
//! - and any mismatch that remains is dropped by the API rather than refused (`prefix_mismatch_behavior:
//!   drop_block`), so a turn degrades to answering without that reasoning instead of failing.
//!
//! Like [`crate::llm`], this module only turns values into JSON and SSE lines back into values; [`crate::transport`]
//! carries it.

use crate::llm::{ChatRequest, Completion, LlmError, Message, Role, ToolCall, Usage};
use serde_json::{Value, json};

/// The API version sent with every request.
pub const API_VERSION: &str = "2026-10-21";

/// The beta that lets a request say what to do with a thinking block whose conversation changed.
const BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

/// The beta for server-side refusal fallbacks.
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

/// The fewest output tokens asked for from a model that thinks: its thinking counts against `max_tokens`, and a
/// cap sized for a spoken reply alone (the host asks for 120 to 300) can be used up before a word is written.
pub const THINKING_MIN_TOKENS: u32 = 2048;

/// The same caps as the OpenAI-style stream ([`crate::llm`]).
const MAX_STREAMED: usize = 1024 * 1024;
const MAX_STREAMED_CALLS: usize = 32;

/// Whether `host` is Anthropic's API, which is then spoken to natively.
#[must_use]
pub fn is_anthropic_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("api.anthropic.com")
}

/// Whether a model takes adaptive thinking (and with it the thinking-binding control). Older models reject the
/// `adaptive` type, so they are sent no `thinking` field at all and run without thinking.
#[must_use]
pub fn thinks(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    [
        "claude-fable",
        "claude-mythos",
        "claude-opus-5",
        "claude-sonnet-5",
        "claude-haiku-5",
        "claude-opus-4-6",
        "claude-opus-4-7",
        "claude-opus-4-8",
        "claude-sonnet-4-6",
    ]
    .iter()
    .any(|p| m.starts_with(p))
}

/// Whether a model takes server-side refusal fallbacks (`fallbacks: "default"`). On the others the field is an error.
#[must_use]
pub fn takes_fallbacks(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    ["claude-fable-5", "claude-opus-5", "claude-sonnet-5-5"]
        .iter()
        .any(|p| m.starts_with(p))
}

/// The `anthropic-beta` header value for a request to `model`, if it needs one.
#[must_use]
pub fn betas(model: &str) -> Option<String> {
    let mut b = Vec::new();
    if thinks(model) {
        b.push(BINDING_BETA);
    }
    if takes_fallbacks(model) {
        b.push(FALLBACK_BETA);
    }
    (!b.is_empty()).then(|| b.join(","))
}

/// A tool call's arguments as the JSON object Anthropic wants. Models sometimes write invalid JSON; that, or
/// anything that is not an object, goes back as an empty object (the host has already answered the call).
fn input_of(arguments: &str) -> Value {
    match serde_json::from_str::<Value>(arguments) {
        Ok(v @ Value::Object(_)) => v,
        _ => json!({}),
    }
}

/// The content blocks of one of the host's messages.
fn blocks_of(m: &Message, keep_native: bool) -> Vec<Value> {
    match m.role {
        Role::Tool => vec![json!({
            "type": "tool_result",
            "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
            "content": if m.content.is_empty() { "(no output)" } else { m.content.as_str() },
        })],
        Role::User | Role::System => {
            if m.content.trim().is_empty() {
                Vec::new()
            } else {
                vec![json!({ "type": "text", "text": m.content })]
            }
        }
        Role::Assistant => {
            if keep_native && let Some(native) = &m.blocks {
                return replay(native, m);
            }
            let mut v = Vec::new();
            if !m.content.trim().is_empty() {
                v.push(json!({ "type": "text", "text": m.content }));
            }
            for c in &m.tool_calls {
                v.push(json!({ "type": "tool_use", "id": c.id, "name": c.name, "input": input_of(&c.arguments) }));
            }
            v
        }
    }
}

/// The reply's own blocks, as the model sent them, with the host's view of its calls laid over its `tool_use`
/// blocks in order: the host may have renamed a call id that clashed with an earlier one, and the result answers the
/// new id. Thinking (and every other) block goes back byte for byte, which is what its signature needs.
fn replay(native: &[Value], m: &Message) -> Vec<Value> {
    let mut calls = m.tool_calls.iter();
    let mut v: Vec<Value> = native
        .iter()
        .filter_map(|b| match b.get("type").and_then(Value::as_str) {
            Some("tool_use") => calls.next().map(|c| {
                let mut b = b.clone();
                b["id"] = json!(c.id);
                b
            }),
            Some("text")
                if b.get("text")
                    .and_then(Value::as_str)
                    .is_none_or(|t| t.trim().is_empty()) =>
            {
                None
            }
            _ => Some(b.clone()),
        })
        .collect();
    // Calls the host knows of beyond the model's own (none in practice) still need their blocks, or their results
    // would answer nothing.
    for c in calls {
        v.push(json!({ "type": "tool_use", "id": c.id, "name": c.name, "input": input_of(&c.arguments) }));
    }
    v
}

/// The request body for `req`, streamed.
#[must_use]
pub fn request_body(req: &ChatRequest) -> Value {
    // System messages become the top-level `system`, in order. The host puts one first; any later one is folded in
    // too, keeping its authority (a system note in the middle of the user's turns would read as theirs).
    let system: Vec<&str> = req
        .messages
        .iter()
        .filter(|m| m.role == Role::System && !m.content.trim().is_empty())
        .map(|m| m.content.as_str())
        .collect();
    // Thinking is replayed for the turn in progress only: the replies after the last thing the user said.
    let last_user = req
        .messages
        .iter()
        .rposition(|m| m.role == Role::User)
        .unwrap_or(0);
    let mut messages: Vec<(String, Vec<Value>)> = Vec::new();
    for (i, m) in req.messages.iter().enumerate() {
        if m.role == Role::System {
            continue;
        }
        let role = if m.role == Role::Assistant {
            "assistant"
        } else {
            "user"
        };
        let blocks = blocks_of(m, i > last_user);
        if blocks.is_empty() {
            continue;
        }
        match messages.last_mut() {
            // The API wants the roles to take turns, and every result of one round in one user message.
            Some((r, b)) if r == role => b.extend(blocks),
            _ => messages.push((role.to_owned(), blocks)),
        }
    }
    // A history trimmed from the front can start part way through an exchange (a reply, or results whose calls
    // were trimmed): the API wants a user message first, and a result needs its call before it.
    while let Some((role, blocks)) = messages.first() {
        let orphan_results = blocks
            .iter()
            .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"));
        if role == "assistant" || orphan_results {
            messages.remove(0);
        } else {
            break;
        }
    }
    let mut body = json!({
        "model": req.model,
        "max_tokens": if thinks(&req.model) { req.max_tokens.max(THINKING_MIN_TOKENS) } else { req.max_tokens },
        "stream": true,
        "messages": messages
            .into_iter()
            .map(|(role, content)| json!({ "role": role, "content": content }))
            .collect::<Vec<_>>(),
        // The system prompt and the tools are the same on every round and every turn: cache them.
        "cache_control": { "type": "ephemeral" },
    });
    if !system.is_empty() {
        body["system"] = json!(system.join("\n\n"));
    }
    if !req.tools.is_empty() {
        body["tools"] = Value::Array(
            req.tools
                .iter()
                .map(|t| {
                    let mut schema = t.parameters.clone();
                    if let Some(o) = schema.as_object_mut() {
                        o.entry("type").or_insert_with(|| json!("object"));
                    } else {
                        schema = json!({ "type": "object", "properties": {} });
                    }
                    json!({ "name": t.name, "description": t.description, "input_schema": schema })
                })
                .collect(),
        );
    }
    if thinks(&req.model) {
        body["thinking"] = json!({
            "type": "adaptive",
            "block_binding": { "prefix_mismatch_behavior": "drop_block" },
        });
    }
    if takes_fallbacks(&req.model) {
        body["fallbacks"] = json!("default");
    }
    body
}

/// The provider's message from an error body or an `error` stream event.
#[must_use]
pub fn error_message(v: &Value) -> Option<String> {
    let e = v.get("error")?;
    Some(
        e.get("message")
            .and_then(Value::as_str)
            .map_or_else(|| e.to_string(), str::to_owned),
    )
}

/// One content block being streamed.
#[derive(Debug)]
struct Open {
    block: Value,
    /// Text of a `text` block, the thinking of a `thinking` block, or the input JSON of a `tool_use` block.
    text: String,
    signature: String,
}

/// Accumulates a streamed Messages response, event by event.
#[derive(Debug, Default)]
pub struct Accumulator {
    open: Option<(usize, Open)>,
    blocks: Vec<Value>,
    text: String,
    calls: Vec<ToolCall>,
    kept: usize,
    stop_reason: Option<String>,
    refusal: Option<String>,
    usage: Usage,
    saw_usage: bool,
    done: bool,
}

/// What one line of the stream gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// More reply text.
    Text(String),
    /// The message is complete.
    Done,
}

fn tokens(v: Option<&Value>) -> u64 {
    v.and_then(Value::as_u64).unwrap_or(0)
}

impl Accumulator {
    /// Process one SSE line (without its line ending). Only `data:` lines carry anything; each holds its event's
    /// type in `type`.
    ///
    /// # Errors
    /// An `error` event, a refusal, JSON that cannot be parsed, or a reply over the size caps.
    pub fn feed_line(&mut self, line: &str) -> Result<Vec<Event>, LlmError> {
        let line = line.trim_end_matches('\r');
        let Some(data) = line.strip_prefix("data:") else {
            return Ok(Vec::new());
        };
        let v: Value =
            serde_json::from_str(data.trim()).map_err(|e| LlmError::Malformed(e.to_string()))?;
        let mut events = Vec::new();
        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "error" => {
                return Err(LlmError::Provider(
                    error_message(&v).unwrap_or_else(|| "error".into()),
                ));
            }
            "message_start" => {
                if let Some(u) = v.pointer("/message/usage") {
                    self.add_input(u);
                }
            }
            "content_block_start" => {
                let index = tokens(v.get("index")) as usize;
                let block = v.get("content_block").cloned().unwrap_or(Value::Null);
                self.close();
                if block.get("type").and_then(Value::as_str) == Some("tool_use")
                    && self.calls.len() >= MAX_STREAMED_CALLS
                {
                    return Err(LlmError::Malformed("too many tool calls".into()));
                }
                let text = block
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if !text.is_empty() {
                    events.push(Event::Text(text.clone()));
                }
                self.open = Some((
                    index,
                    Open {
                        block,
                        text,
                        signature: String::new(),
                    },
                ));
            }
            "content_block_delta" => {
                let d = v.get("delta").unwrap_or(&Value::Null);
                let Some((_, open)) = self.open.as_mut() else {
                    return Ok(events);
                };
                let piece = match d.get("type").and_then(Value::as_str) {
                    Some("text_delta") => d
                        .get("text")
                        .and_then(Value::as_str)
                        .inspect(|t| events.push(Event::Text((*t).to_owned()))),
                    Some("thinking_delta") => d.get("thinking").and_then(Value::as_str),
                    Some("input_json_delta") => d.get("partial_json").and_then(Value::as_str),
                    Some("signature_delta") => {
                        if let Some(s) = d.get("signature").and_then(Value::as_str) {
                            open.signature.push_str(s);
                        }
                        None
                    }
                    _ => None,
                };
                if let Some(p) = piece {
                    open.text.push_str(p);
                    self.kept = self.kept.saturating_add(p.len());
                    if self.kept > MAX_STREAMED {
                        return Err(LlmError::Malformed("response too large".into()));
                    }
                }
            }
            "content_block_stop" => self.close(),
            "message_delta" => {
                if let Some(r) = v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop_reason = Some(r.to_owned());
                }
                if let Some(d) = v.pointer("/delta/stop_details") {
                    self.refusal = d
                        .get("explanation")
                        .or_else(|| d.get("category"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
                if let Some(u) = v.get("usage") {
                    // `output_tokens` here is the running total for the message; the input counts, when given,
                    // repeat the start's.
                    self.usage.completion_tokens =
                        u32::try_from(tokens(u.get("output_tokens"))).unwrap_or(u32::MAX);
                    self.saw_usage = true;
                }
            }
            "message_stop" => {
                self.close();
                self.done = true;
                events.push(Event::Done);
            }
            _ => {} // ping, and kinds a later API adds
        }
        Ok(events)
    }

    /// Count the prompt as the provider bills it: tokens read from the cache cost a tenth of an ordinary one and
    /// tokens written to it a quarter more, so they are folded into one price-weighted count for the spend cap
    /// ([`crate::usage`]), which knows one input price.
    fn add_input(&mut self, u: &Value) {
        let plain = tokens(u.get("input_tokens")) as f64;
        let written = tokens(u.get("cache_creation_input_tokens")) as f64;
        let read = tokens(u.get("cache_read_input_tokens")) as f64;
        let weighted = (plain + written * 1.25 + read * 0.1).ceil();
        self.usage.prompt_tokens = u32::try_from(weighted as u64).unwrap_or(u32::MAX);
        self.usage.completion_tokens = u32::try_from(tokens(u.get("output_tokens"))).unwrap_or(0);
        self.saw_usage = true;
    }

    /// Finish the open block and keep it.
    fn close(&mut self) {
        let Some((_, open)) = self.open.take() else {
            return;
        };
        let Open {
            mut block,
            text,
            signature,
        } = open;
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                self.text.push_str(&text);
                block["text"] = json!(text);
            }
            Some("thinking") => {
                block["thinking"] = json!(text);
                if !signature.is_empty() {
                    block["signature"] = json!(signature);
                }
            }
            Some("tool_use") => {
                let input = if text.trim().is_empty() {
                    block.get("input").cloned().unwrap_or_else(|| json!({}))
                } else {
                    serde_json::from_str(&text).unwrap_or_else(|_| json!({}))
                };
                let arguments = if text.trim().is_empty() {
                    input.to_string()
                } else {
                    text
                };
                block["input"] = input;
                self.calls.push(ToolCall {
                    id: block
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    name: block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    arguments,
                });
            }
            _ => {}
        }
        self.blocks.push(block);
    }

    /// Whether the stream ended properly, and the reply is one the host can use.
    ///
    /// # Errors
    /// A cut-off stream, a refusal, or a tool call cut off at the token limit.
    pub fn check_whole(&self) -> Result<(), LlmError> {
        if !self.done && self.stop_reason.is_none() {
            return Err(LlmError::Malformed(
                "the stream ended before the reply was finished".into(),
            ));
        }
        if self.stop_reason.as_deref() == Some("refusal") {
            return Err(LlmError::Provider(match &self.refusal {
                Some(why) => format!("the model declined to answer ({why})"),
                None => "the model declined to answer".into(),
            }));
        }
        if self.stop_reason.as_deref() == Some("max_tokens") && !self.calls.is_empty() {
            return Err(LlmError::Malformed(
                "the reply reached the length limit in the middle of a tool call".into(),
            ));
        }
        Ok(())
    }

    /// The finished response, in the host's terms.
    #[must_use]
    pub fn finish(mut self) -> Completion {
        self.close();
        let finish_reason = self.stop_reason.as_deref().map(|r| {
            match r {
                "tool_use" => "tool_calls",
                "max_tokens" | "model_context_window_exceeded" => "length",
                _ => "stop",
            }
            .to_owned()
        });
        let calls: Vec<ToolCall> = self
            .calls
            .into_iter()
            .filter(|c| !c.name.is_empty())
            .collect();
        Completion {
            text: self.text,
            tool_calls: calls,
            finish_reason,
            usage: self.saw_usage.then_some(self.usage),
            blocks: Some(self.blocks),
        }
    }
}

/// Parse a whole (non-streamed) Messages response, for a server that answers without streaming.
///
/// # Errors
/// A provider error, a refusal, or JSON that is not a message.
pub fn parse_message(body: &str) -> Result<Completion, LlmError> {
    let v: Value = serde_json::from_str(body).map_err(|e| LlmError::Malformed(e.to_string()))?;
    if let Some(m) = error_message(&v) {
        return Err(LlmError::Provider(m));
    }
    let content = v
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| LlmError::Malformed("no content".into()))?;
    let mut acc = Accumulator::default();
    if let Some(u) = v.get("usage") {
        acc.add_input(u);
    }
    for (i, b) in content.iter().enumerate() {
        let mut block = b.clone();
        let text = match b.get("type").and_then(Value::as_str) {
            Some("text") => b
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            Some("thinking") => b
                .get("thinking")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            Some("tool_use") => b.get("input").map(Value::to_string).unwrap_or_default(),
            _ => String::new(),
        };
        if let Some(o) = block.as_object_mut()
            && b.get("type").and_then(Value::as_str) == Some("text")
        {
            o.insert("text".into(), json!(""));
        }
        acc.close();
        acc.open = Some((
            i,
            Open {
                block,
                text,
                signature: b
                    .get("signature")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            },
        ));
    }
    acc.close();
    acc.stop_reason = v
        .get("stop_reason")
        .and_then(Value::as_str)
        .map(str::to_owned);
    acc.refusal = v
        .pointer("/stop_details/explanation")
        .and_then(Value::as_str)
        .map(str::to_owned);
    acc.done = true;
    acc.check_whole()?;
    Ok(acc.finish())
}

#[cfg(test)]
#[path = "anthropic_tests.rs"]
mod tests;
