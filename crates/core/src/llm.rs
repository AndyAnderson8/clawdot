//! OpenAI-compatible chat completions: request building, response and stream parsing, tool-call
//! accumulation, and sentence splitting for streamed speech (REQ-AST-001, 002, 003, 009).
//!
//! This module is transport-free: it turns values into JSON and JSON (or SSE lines) back into values, so
//! it is tested without a network. [`crate::transport`] carries it over HTTP.

use crate::lang::Language;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::fmt;

/// Who said it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Instructions to the model.
    System,
    /// The user.
    User,
    /// The model.
    Assistant,
    /// A tool's result.
    Tool,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

/// A model's request to run a tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    /// Provider-assigned identifier, echoed back with the result.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Arguments as JSON text (models sometimes produce invalid JSON; parse defensively).
    pub arguments: String,
}

/// A call id of nine ASCII letters and digits: `prefix` (four characters) and five base-36 digits of the
/// counter `n`. Every OpenAI-compatible provider accepts that shape (Mistral wants exactly nine
/// alphanumerics). The host writes ids with the prefix `host`, parsed replies with `call`.
#[must_use]
pub(crate) fn call_id(prefix: &str, mut n: u32) -> String {
    let mut digits = [b'0'; 5];
    for d in digits.iter_mut().rev() {
        *d = b"0123456789abcdefghijklmnopqrstuvwxyz"[(n % 36) as usize];
        n /= 36;
    }
    format!("{prefix}{}", String::from_utf8_lossy(&digits))
}

/// The next id after `*counter` (which wraps within the five digits) that `taken` does not claim. The
/// callers hold far fewer ids than there are digits, so this ends.
pub(crate) fn fresh_call_id(
    prefix: &str,
    counter: &mut u32,
    taken: impl Fn(&str) -> bool,
) -> String {
    const SPACE: u32 = 36 * 36 * 36 * 36 * 36;
    loop {
        let id = call_id(prefix, *counter);
        *counter = (*counter + 1) % SPACE;
        if !taken(&id) {
            return id;
        }
    }
}

/// Give every call without an id, and every call that repeats an earlier call's id, one of its own (`call` and
/// five digits, the nine-alphanumeric shape every provider accepts), different from every id the reply has. A
/// provider that repeats an id would otherwise have two results answer one call. The first use of an id the
/// provider sent is kept as it is. The callers cap the calls at [`MAX_STREAMED_CALLS`], and each lookup is in a
/// set, so this stays cheap whatever the reply holds.
fn name_unnamed_calls(calls: &mut [ToolCall]) {
    let sent: HashSet<String> = calls
        .iter()
        .filter(|c| !c.id.is_empty())
        .map(|c| c.id.clone())
        .collect();
    let mut used: HashSet<String> = HashSet::with_capacity(calls.len());
    let mut next = 0;
    for c in calls.iter_mut() {
        if c.id.is_empty() || used.contains(&c.id) {
            c.id = fresh_call_id("call", &mut next, |id| {
                sent.contains(id) || used.contains(id)
            });
        }
        used.insert(c.id.clone());
    }
}

/// One message in a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Who said it.
    pub role: Role,
    /// The text.
    pub content: String,
    /// Tool calls requested (assistant messages only).
    pub tool_calls: Vec<ToolCall>,
    /// Which call this answers (tool messages only).
    pub tool_call_id: Option<String>,
    /// The provider's own content blocks for this assistant reply, when it has a native form (Anthropic: the
    /// `thinking` blocks that must go back unchanged while the turn's tool calls are answered). `None` for every
    /// message the host wrote and for OpenAI-style providers, which never read it.
    pub blocks: Option<Vec<Value>>,
}

impl Message {
    fn plain(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            blocks: None,
        }
    }
    /// A system message.
    pub fn system(content: impl Into<String>) -> Self {
        Self::plain(Role::System, content)
    }
    /// A user message.
    pub fn user(content: impl Into<String>) -> Self {
        Self::plain(Role::User, content)
    }
    /// A plain assistant reply.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::plain(Role::Assistant, content)
    }
    /// An assistant message that requests tool calls.
    #[must_use]
    pub fn assistant_calls(content: impl Into<String>, calls: Vec<ToolCall>) -> Self {
        Self {
            tool_calls: calls,
            ..Self::plain(Role::Assistant, content)
        }
    }
    /// A tool's result.
    pub fn tool_result(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            tool_call_id: Some(call_id.into()),
            ..Self::plain(Role::Tool, content)
        }
    }

    /// The wire form.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut m = json!({ "role": self.role.as_str() });
        if self.tool_calls.is_empty() {
            m["content"] = json!(self.content);
        } else {
            m["content"] = if self.content.is_empty() {
                Value::Null
            } else {
                json!(self.content)
            };
            m["tool_calls"] = Value::Array(
                self.tool_calls
                    .iter()
                    .map(|c| {
                        json!({ "id": c.id, "type": "function",
                                "function": { "name": c.name, "arguments": c.arguments } })
                    })
                    .collect(),
            );
        }
        if let Some(id) = &self.tool_call_id {
            m["tool_call_id"] = json!(id);
        }
        m
    }

    /// Approximate size for history budgeting.
    #[must_use]
    pub fn size(&self) -> usize {
        self.content.len()
            + self
                .tool_calls
                .iter()
                .map(|c| c.name.len() + c.arguments.len() + 24)
                .sum::<usize>()
            + 16
    }
}

/// A tool the model may call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    /// Name, `[a-z0-9_]`.
    pub name: String,
    /// What it does, for the model.
    pub description: String,
    /// JSON Schema of the arguments.
    pub parameters: Value,
}

impl ToolSpec {
    /// The wire form.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({ "type": "function",
                "function": { "name": self.name, "description": self.description, "parameters": self.parameters } })
    }
}

/// A chat completion request.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    /// Model identifier.
    pub model: String,
    /// The conversation so far.
    pub messages: Vec<Message>,
    /// Tools offered.
    pub tools: Vec<ToolSpec>,
    /// Cap on generated tokens (REQ-AST-011).
    pub max_tokens: u32,
}

impl ChatRequest {
    /// The request body.
    #[must_use]
    pub fn to_json(&self, stream: bool) -> Value {
        let mut body = json!({
            "model": self.model,
            "messages": self.messages.iter().map(Message::to_json).collect::<Vec<_>>(),
            "max_tokens": self.max_tokens,
            "stream": stream,
        });
        if !self.tools.is_empty() {
            body["tools"] = Value::Array(self.tools.iter().map(ToolSpec::to_json).collect());
            body["tool_choice"] = json!("auto");
        }
        if stream {
            body["stream_options"] = json!({ "include_usage": true });
        }
        body
    }

    /// Bytes this request sends, counted without building it: every message (the system prompt among them)
    /// and every tool specification, which goes out again with each round. The basis of the estimate in
    /// [`crate::usage`] when a provider reports no tokens.
    #[must_use]
    pub fn sent_bytes(&self) -> usize {
        /// Counts what is written to it and keeps nothing.
        struct Count(usize);
        impl std::io::Write for Count {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0 += b.len();
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let tools: usize = self
            .tools
            .iter()
            .map(|t| {
                let mut n = Count(0);
                // Counting cannot fail; a schema that will not serialise is counted as its name alone.
                let _ = serde_json::to_writer(&mut n, &t.parameters);
                t.name.len() + t.description.len() + n.0 + 48
            })
            .sum();
        self.messages.iter().map(Message::size).sum::<usize>() + tools
    }
}

/// Token and cost accounting for one response.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Usage {
    /// Prompt tokens.
    pub prompt_tokens: u32,
    /// Generated tokens.
    pub completion_tokens: u32,
    /// Cost in US dollars when the provider reports it (OpenRouter does).
    pub cost_usd: Option<f64>,
}

/// A finished response.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Completion {
    /// The text.
    pub text: String,
    /// Tools the model wants run.
    pub tool_calls: Vec<ToolCall>,
    /// Why it stopped (`stop`, `tool_calls`, `length`, ...).
    pub finish_reason: Option<String>,
    /// Accounting, if reported.
    pub usage: Option<Usage>,
    /// The provider's own content blocks, in order, when it has a native form ([`Message::blocks`]).
    pub blocks: Option<Vec<Value>>,
}

impl Completion {
    /// Bytes the model sent back: its words and its tool calls. See [`ChatRequest::sent_bytes`].
    #[must_use]
    pub fn received_bytes(&self) -> usize {
        self.text.len()
            + self
                .tool_calls
                .iter()
                .map(|c| c.name.len() + c.arguments.len() + 24)
                .sum::<usize>()
    }
}

/// Why a request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmError {
    /// Network or HTTP failure.
    Transport(String),
    /// The provider returned an error.
    Provider(String),
    /// The response was not understood.
    Malformed(String),
    /// The provider started to answer and the answer did not arrive whole: the stream was cut, the reply
    /// was larger than allowed, or a line of it could not be read. The prompt was received, so the provider
    /// may have billed it (see [`LlmError::may_be_billed`]).
    Interrupted(String),
}

impl LlmError {
    /// Whether the provider may have charged for the request that failed with this error. A refusal before
    /// any answer (an HTTP error status, no connection) is free; an answer cut off part way is not.
    #[must_use]
    pub const fn may_be_billed(&self) -> bool {
        matches!(self, Self::Interrupted(_))
    }
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Interrupted(e) => write!(f, "the language model's answer was cut off: {e}"),
            Self::Transport(e) => write!(f, "could not reach the language model: {e}"),
            Self::Provider(e) => write!(f, "the language model reported an error: {e}"),
            Self::Malformed(e) => write!(f, "unexpected response from the language model: {e}"),
        }
    }
}

impl std::error::Error for LlmError {}

fn parse_usage(v: &Value) -> Option<Usage> {
    // Servers that stream usage send `"usage": null` on every chunk but the last: that is no usage.
    let u = v.get("usage").filter(|u| u.is_object())?;
    Some(Usage {
        prompt_tokens: u
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        completion_tokens: u
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        cost_usd: u.get("cost").and_then(Value::as_f64),
    })
}

fn provider_error(v: &Value) -> Option<LlmError> {
    let e = v.get("error")?;
    let msg = e
        .get("message")
        .and_then(Value::as_str)
        .map_or_else(|| e.to_string(), str::to_owned);
    Some(LlmError::Provider(msg))
}

/// Parse a non-streaming response body.
///
/// # Errors
/// [`LlmError::Provider`] for an error object, [`LlmError::Malformed`] otherwise.
pub fn parse_completion(body: &str) -> Result<Completion, LlmError> {
    let v: Value = serde_json::from_str(body).map_err(|e| LlmError::Malformed(e.to_string()))?;
    if let Some(err) = provider_error(&v) {
        return Err(err);
    }
    let choice = v
        .pointer("/choices/0")
        .ok_or_else(|| LlmError::Malformed("no choices".into()))?;
    let msg = choice.get("message").unwrap_or(&Value::Null);
    let calls = msg.get("tool_calls").and_then(Value::as_array);
    // The same cap as a streamed reply. A body of 1 MiB holds tens of thousands of tiny calls; no turn runs that
    // many, and checking their ids would hold the runtime the whole core shares.
    if calls.is_some_and(|c| c.len() > MAX_STREAMED_CALLS) {
        return Err(LlmError::Malformed("too many tool calls".into()));
    }
    let mut tool_calls: Vec<ToolCall> = calls
        .map(|calls| {
            calls
                .iter()
                .map(|c| ToolCall {
                    id: c.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
                    name: c
                        .pointer("/function/name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    arguments: c
                        .pointer("/function/arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}")
                        .to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    name_unnamed_calls(&mut tool_calls);
    let finish_reason = choice.get("finish_reason").and_then(Value::as_str);
    if finish_reason == Some("length") && !tool_calls.is_empty() {
        return Err(LlmError::Malformed(
            "the reply reached the length limit in the middle of a tool call".into(),
        ));
    }
    Ok(Completion {
        text: msg
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        tool_calls,
        finish_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_owned),
        usage: parse_usage(&v),
        blocks: None,
    })
}

/// A piece of a streamed response, as it arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// More text; feed it to a [`SentenceSplitter`] for streamed speech.
    Text(String),
    /// The stream is finished.
    Done,
}

#[derive(Debug, Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

/// The most reply text plus tool-call arguments one streamed response may accumulate. A non-streamed body is
/// capped at the same size in the transport; a stream has no length of its own, only the call deadline.
const MAX_STREAMED: usize = 1024 * 1024;
/// The most distinct tool calls one streamed response may open, and the most a non-streamed one may hold.
const MAX_STREAMED_CALLS: usize = 32;

/// Accumulates a streamed (SSE) response line by line.
#[derive(Debug, Default)]
pub struct StreamAccumulator {
    text: String,
    calls: BTreeMap<usize, PartialCall>,
    /// Bytes of text, names and arguments kept so far, against [`MAX_STREAMED`].
    kept: usize,
    finish_reason: Option<String>,
    usage: Option<Usage>,
}

impl StreamAccumulator {
    /// Process one SSE line (without its line ending).
    ///
    /// # Errors
    /// A provider error object, or JSON that cannot be parsed.
    pub fn feed_line(&mut self, line: &str) -> Result<Vec<StreamEvent>, LlmError> {
        let line = line.trim_end_matches('\r');
        let Some(data) = line.strip_prefix("data:") else {
            return Ok(Vec::new()); // comments (": OPENROUTER PROCESSING"), blank lines, other fields
        };
        let data = data.trim();
        if data == "[DONE]" {
            return Ok(vec![StreamEvent::Done]);
        }
        let v: Value =
            serde_json::from_str(data).map_err(|e| LlmError::Malformed(e.to_string()))?;
        if let Some(err) = provider_error(&v) {
            return Err(err);
        }
        if let Some(u) = parse_usage(&v) {
            self.usage = Some(u);
        }
        let mut events = Vec::new();
        if let Some(choice) = v.pointer("/choices/0") {
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                self.finish_reason = Some(reason.to_owned());
            }
            let delta = choice.get("delta").unwrap_or(&Value::Null);
            if let Some(t) = delta.get("content").and_then(Value::as_str) {
                if !t.is_empty() {
                    self.keep(t.len())?;
                    self.text.push_str(t);
                    events.push(StreamEvent::Text(t.to_owned()));
                }
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for c in calls {
                    self.feed_tool_call(c)?;
                }
            }
        }
        Ok(events)
    }

    /// Add one streamed tool-call fragment to the call it belongs to.
    fn feed_tool_call(&mut self, c: &Value) -> Result<(), LlmError> {
        let id = c
            .get("id")
            .and_then(Value::as_str)
            .filter(|i| !i.is_empty());
        let name = c.pointer("/function/name").and_then(Value::as_str);
        let args = c.pointer("/function/arguments").and_then(Value::as_str);
        let index = match c
            .get("index")
            .and_then(Value::as_u64)
            .and_then(|i| usize::try_from(i).ok())
        {
            Some(i) => i,
            // No index: the chunk belongs to the newest call, unless it opens another one
            // (a new id, or a second name).
            None => self.calls.iter().next_back().map_or(0, |(i, last)| {
                let new_id = id.is_some_and(|id| !last.id.is_empty() && id != last.id);
                let new_name = name.is_some_and(|n| !n.is_empty() && !last.name.is_empty())
                    && id.is_none_or(|id| id != last.id);
                if new_id || new_name { i + 1 } else { *i }
            }),
        };
        if !self.calls.contains_key(&index) && self.calls.len() >= MAX_STREAMED_CALLS {
            return Err(LlmError::Malformed("too many tool calls".into()));
        }
        self.keep(id.map_or(0, str::len) + name.map_or(0, str::len) + args.map_or(0, str::len))?;
        let p = self.calls.entry(index).or_default();
        if let Some(id) = id {
            p.id = id.to_owned();
        }
        if let Some(name) = name {
            p.name.push_str(name);
        }
        if let Some(args) = args {
            p.arguments.push_str(args);
        }
        Ok(())
    }

    /// Count `n` more bytes kept, failing once a response is larger than any sane reply.
    fn keep(&mut self, n: usize) -> Result<(), LlmError> {
        self.kept = self.kept.saturating_add(n);
        if self.kept > MAX_STREAMED {
            return Err(LlmError::Malformed("response too large".into()));
        }
        Ok(())
    }

    /// Whether what arrived is a whole reply. `done` is whether the stream's `[DONE]` line was seen.
    ///
    /// # Errors
    /// A stream that ended with neither `[DONE]` nor a finish reason was cut off: its text is a truncated
    /// answer and its tool calls may carry half an argument list. A reply that stopped at the length limit
    /// while calling a tool has arguments that were cut off at the limit.
    pub fn check_whole(&self, done: bool) -> Result<(), LlmError> {
        if !done && self.finish_reason.is_none() {
            return Err(LlmError::Malformed(
                "the stream ended before the reply was finished".into(),
            ));
        }
        if self.finish_reason.as_deref() == Some("length")
            && self.calls.values().any(|c| !c.name.is_empty())
        {
            return Err(LlmError::Malformed(
                "the reply reached the length limit in the middle of a tool call".into(),
            ));
        }
        Ok(())
    }

    /// The finished response.
    #[must_use]
    pub fn finish(self) -> Completion {
        // The id arrives on a call's first chunk only (or never), so a missing one is made here, once per call.
        let mut tool_calls: Vec<ToolCall> = self
            .calls
            .into_values()
            .filter(|c| !c.name.is_empty())
            .map(|c| ToolCall {
                id: c.id,
                name: c.name,
                arguments: if c.arguments.trim().is_empty() {
                    "{}".into()
                } else {
                    c.arguments
                },
            })
            .collect();
        name_unnamed_calls(&mut tool_calls);
        Completion {
            text: self.text,
            tool_calls,
            finish_reason: self.finish_reason,
            usage: self.usage,
            blocks: None,
        }
    }
}

/// Cuts streamed text into speakable sentences so TTS can start before the reply is finished
/// (REQ-VOI-004).
#[derive(Debug)]
pub struct SentenceSplitter {
    lang: &'static Language,
    buf: String,
}

/// A sentence is emitted early at a comma or space once it passes this length.
const LONG_RUN: usize = 160;

impl SentenceSplitter {
    /// A splitter for text in `lang`, which says which abbreviations end in a full stop without ending the sentence.
    #[must_use]
    pub fn new(lang: &'static Language) -> Self {
        Self {
            lang,
            buf: String::new(),
        }
    }

    fn ends_sentence(&self, s: &str, i: usize) -> bool {
        let bytes = s.as_bytes();
        if !matches!(bytes[i], b'.' | b'!' | b'?') {
            return false;
        }
        match bytes.get(i + 1) {
            Some(b) if !b.is_ascii_whitespace() => return false, // "3.5", "example.com", "...."
            None => return false,                                // wait for more text
            _ => {}
        }
        if bytes[i] == b'.' {
            let word_start = s[..i]
                .rfind(|c: char| c.is_whitespace())
                .map_or(0, |p| p + 1);
            let word = s[word_start..i].to_ascii_lowercase();
            if self.lang.abbreviations.contains(&word.as_str()) {
                return false;
            }
        }
        true
    }

    /// Add text; returns any complete sentences.
    pub fn push(&mut self, text: &str) -> Vec<String> {
        self.buf.push_str(text);
        let mut out = Vec::new();
        loop {
            let cut = (0..self.buf.len())
                .filter(|&i| self.buf.is_char_boundary(i))
                .find(|&i| self.ends_sentence(&self.buf, i))
                .map(|i| i + 1)
                .or_else(|| {
                    // No terminator for a long time: split at the last comma or space.
                    (self.buf.len() > LONG_RUN)
                        .then(|| {
                            // LONG_RUN is a byte count: back up to a character boundary before slicing.
                            let mut end = LONG_RUN;
                            while !self.buf.is_char_boundary(end) {
                                end -= 1;
                            }
                            self.buf[..end].rfind([',', ';', ' ']).map(|p| p + 1)
                        })
                        .flatten()
                });
            let Some(cut) = cut else { break };
            let sentence: String = self.buf.drain(..cut).collect();
            let sentence = sentence.trim();
            if !sentence.is_empty() {
                out.push(sentence.to_owned());
            }
        }
        out
    }

    /// The remainder, at the end of the stream.
    pub fn flush(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.buf);
        let rest = rest.trim();
        (!rest.is_empty()).then(|| rest.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_have_the_openai_shape() {
        let req = ChatRequest {
            model: "openai/gpt-4o-mini".into(),
            messages: vec![Message::system("be brief"), Message::user("hi")],
            tools: vec![ToolSpec {
                name: "get_time".into(),
                description: "current time".into(),
                parameters: json!({"type":"object","properties":{}}),
            }],
            max_tokens: 200,
        };
        let j = req.to_json(true);
        assert_eq!(j["model"], "openai/gpt-4o-mini");
        assert_eq!(j["max_tokens"], 200);
        assert_eq!(j["stream"], true);
        assert_eq!(j["stream_options"]["include_usage"], true);
        assert_eq!(j["messages"][1], json!({"role":"user","content":"hi"}));
        assert_eq!(j["tools"][0]["function"]["name"], "get_time");
        assert_eq!(j["tool_choice"], "auto");
        let plain = ChatRequest {
            tools: vec![],
            ..req
        }
        .to_json(false);
        assert!(plain.get("tools").is_none() && plain.get("stream_options").is_none());
    }

    #[test]
    fn tool_messages_serialise_correctly() {
        let calls = vec![ToolCall {
            id: "c1".into(),
            name: "set_timer".into(),
            arguments: "{\"seconds\":60}".into(),
        }];
        let a = Message::assistant_calls("", calls).to_json();
        assert_eq!(a["content"], Value::Null);
        assert_eq!(
            a["tool_calls"][0]["function"]["arguments"],
            "{\"seconds\":60}"
        );
        let t = Message::tool_result("c1", "done").to_json();
        assert_eq!(
            (t["role"].as_str(), t["tool_call_id"].as_str()),
            (Some("tool"), Some("c1"))
        );
    }

    #[test]
    fn a_plain_response_parses() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"Hello there."},"finish_reason":"stop"}],
                        "usage":{"prompt_tokens":12,"completion_tokens":3,"cost":0.00002}}"#;
        let c = parse_completion(body).unwrap();
        assert_eq!(
            (c.text.as_str(), c.finish_reason.as_deref()),
            ("Hello there.", Some("stop"))
        );
        assert_eq!(
            c.usage,
            Some(Usage {
                prompt_tokens: 12,
                completion_tokens: 3,
                cost_usd: Some(0.00002)
            })
        );
    }

    #[test]
    fn a_tool_call_response_parses() {
        let body = r#"{"choices":[{"message":{"content":null,"tool_calls":[
            {"id":"call_1","type":"function","function":{"name":"set_timer","arguments":"{\"seconds\":600}"}}]},
            "finish_reason":"tool_calls"}]}"#;
        let c = parse_completion(body).unwrap();
        assert_eq!(c.text, "");
        assert_eq!(
            c.tool_calls,
            vec![ToolCall {
                id: "call_1".into(),
                name: "set_timer".into(),
                arguments: "{\"seconds\":600}".into()
            }]
        );
    }

    #[test]
    fn provider_errors_and_garbage_are_errors_not_panics() {
        assert!(
            matches!(parse_completion(r#"{"error":{"message":"rate limited","code":429}}"#), Err(LlmError::Provider(m)) if m == "rate limited")
        );
        assert!(matches!(
            parse_completion("<html>"),
            Err(LlmError::Malformed(_))
        ));
        assert!(matches!(
            parse_completion(r#"{"choices":[]}"#),
            Err(LlmError::Malformed(_))
        ));
    }

    fn stream(lines: &[&str]) -> Result<(Vec<StreamEvent>, Completion), LlmError> {
        let mut acc = StreamAccumulator::default();
        let mut events = Vec::new();
        for l in lines {
            events.extend(acc.feed_line(l)?);
        }
        Ok((events, acc.finish()))
    }

    #[test]
    fn a_streamed_text_reply_accumulates_and_reports_usage() {
        let (events, c) = stream(&[
            ": OPENROUTER PROCESSING",
            r#"data: {"choices":[{"delta":{"role":"assistant","content":"Hel"}}]}"#,
            "",
            r#"data: {"choices":[{"delta":{"content":"lo."}}]}"#,
            r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
            r#"data: {"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":2}}"#,
            "data: [DONE]",
        ])
        .unwrap();
        assert_eq!(c.text, "Hello.");
        assert_eq!(c.finish_reason.as_deref(), Some("stop"));
        assert_eq!(c.usage.map(|u| u.completion_tokens), Some(2));
        assert_eq!(
            events,
            vec![
                StreamEvent::Text("Hel".into()),
                StreamEvent::Text("lo.".into()),
                StreamEvent::Done
            ]
        );
    }

    #[test]
    fn streamed_tool_calls_are_stitched_together_by_index() {
        let (_, c) = stream(&[
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"set_timer","arguments":""}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"sec"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"get_time"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"onds\":30}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        ])
        .unwrap();
        assert_eq!(c.tool_calls.len(), 2);
        assert_eq!(
            (
                c.tool_calls[0].name.as_str(),
                c.tool_calls[0].arguments.as_str()
            ),
            ("set_timer", "{\"seconds\":30}")
        );
        assert_eq!(
            (
                c.tool_calls[1].id.as_str(),
                c.tool_calls[1].arguments.as_str()
            ),
            ("b", "{}"),
            "no arguments becomes an empty object"
        );
    }

    fn well_formed(id: &str) -> bool {
        id.len() == 9 && id.starts_with("call") && id.bytes().all(|b| b.is_ascii_alphanumeric())
    }

    #[test]
    fn a_reply_with_calls_that_have_no_id_gets_distinct_well_formed_ones() {
        let body = r#"{"choices":[{"message":{"content":null,"tool_calls":[
            {"function":{"name":"a","arguments":"{}"}},
            {"id":"","function":{"name":"b","arguments":"{}"}},
            {"id":"keep_me-1","function":{"name":"c","arguments":"{}"}}]},
            "finish_reason":"tool_calls"}]}"#;
        let c = parse_completion(body).unwrap();
        let ids: Vec<&str> = c.tool_calls.iter().map(|t| t.id.as_str()).collect();
        assert!(well_formed(ids[0]) && well_formed(ids[1]), "{ids:?}");
        assert_ne!(ids[0], ids[1]);
        assert_eq!(ids[2], "keep_me-1", "a provider id is kept verbatim");
    }

    #[test]
    fn a_generated_id_never_repeats_one_the_provider_sent() {
        let body = r#"{"choices":[{"message":{"tool_calls":[
            {"id":"call00000","function":{"name":"a"}},
            {"function":{"name":"b"}}]}}]}"#;
        let c = parse_completion(body).unwrap();
        assert_eq!(c.tool_calls[0].id, "call00000");
        assert!(well_formed(&c.tool_calls[1].id));
        assert_ne!(c.tool_calls[1].id, "call00000");
    }

    #[test]
    fn streamed_calls_without_an_id_get_one_each_not_one_per_chunk() {
        let (_, c) = stream(&[
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"a","arguments":""}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"","function":{"name":"b"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":2,"id":"x9","function":{"name":"c"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":2,"function":{"arguments":"{}"}}]}}]}"#,
        ])
        .unwrap();
        let ids: Vec<&str> = c.tool_calls.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids.len(), 3);
        assert!(well_formed(ids[0]) && well_formed(ids[1]), "{ids:?}");
        assert_ne!(ids[0], ids[1]);
        assert_eq!(ids[2], "x9");
    }

    #[test]
    fn mid_stream_errors_surface() {
        let err = stream(&[r#"data: {"error":{"message":"upstream failed"}}"#]).unwrap_err();
        assert_eq!(err, LlmError::Provider("upstream failed".into()));
        assert!(matches!(
            stream(&["data: {not json"]),
            Err(LlmError::Malformed(_))
        ));
    }

    fn split_all(chunks: &[&str]) -> Vec<String> {
        let mut s = SentenceSplitter::new(crate::lang::DEFAULT);
        let mut out: Vec<String> = chunks.iter().flat_map(|c| s.push(c)).collect();
        out.extend(s.flush());
        out
    }

    #[test]
    fn sentences_are_emitted_as_soon_as_they_complete() {
        assert_eq!(
            split_all(&[
                "The timer is set. ",
                "I will tell you",
                " when it is done! Anything else?"
            ]),
            vec![
                "The timer is set.",
                "I will tell you when it is done!",
                "Anything else?"
            ]
        );
    }

    #[test]
    fn decimals_and_abbreviations_do_not_split() {
        assert_eq!(
            split_all(&["It is 3.5 degrees. Dr. Smith agrees, e.g. today. Yes."]),
            vec![
                "It is 3.5 degrees.",
                "Dr. Smith agrees, e.g. today.",
                "Yes."
            ]
        );
        assert_eq!(
            split_all(&["Visit example.com now. Thanks."]),
            vec!["Visit example.com now.", "Thanks."]
        );
    }

    #[test]
    fn a_sentence_ending_in_a_single_letter_word_still_splits() {
        assert_eq!(
            split_all(&["You like it, so do I. Good."]),
            vec!["You like it, so do I.", "Good."]
        );
    }

    #[test]
    fn a_sentence_split_across_chunks_waits_for_its_end() {
        let mut s = SentenceSplitter::new(crate::lang::DEFAULT);
        assert!(s.push("Hello wor").is_empty());
        assert!(
            s.push("ld.").is_empty(),
            "a final period is not yet known to end the sentence"
        );
        assert_eq!(s.push(" Next"), vec!["Hello world."]);
        assert_eq!(s.flush().as_deref(), Some("Next"));
    }

    #[test]
    fn very_long_runs_are_split_so_speech_can_start() {
        let long = "word, ".repeat(60);
        let parts = split_all(&[&long]);
        assert!(
            parts.len() >= 2 && parts.iter().all(|p| p.len() <= 170),
            "{parts:?}"
        );
    }

    #[test]
    fn a_long_run_of_multibyte_text_does_not_panic_the_splitter() {
        // 3-byte characters put byte 160 inside a character; the cut must land on a boundary.
        let long = "\u{4e16}\u{754c}\u{4e16}\u{754c} ".repeat(30);
        let parts = split_all(&[&long]);
        assert!(parts.len() >= 2, "{parts:?}");
        assert_eq!(parts.join("").replace(' ', ""), long.replace(' ', ""));
    }

    #[test]
    fn a_null_usage_field_is_no_usage() {
        // OpenAI-compatible servers put `"usage": null` on every chunk but the last.
        let mut acc = StreamAccumulator::default();
        acc.feed_line(r#"data: {"choices":[{"delta":{"content":"a"}}],"usage":null}"#)
            .unwrap();
        assert_eq!(acc.finish().usage, None);
        let mut acc = StreamAccumulator::default();
        acc.feed_line(r#"data: {"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#)
            .unwrap();
        acc.feed_line(r#"data: {"choices":[],"usage":null}"#)
            .unwrap();
        assert_eq!(acc.finish().usage.map(|u| u.prompt_tokens), Some(3));
    }

    #[test]
    fn a_stream_that_never_ends_cannot_grow_the_reply_without_limit() {
        let mut acc = StreamAccumulator::default();
        let line = format!(
            r#"data: {{"choices":[{{"delta":{{"content":"{}"}}}}]}}"#,
            "x".repeat(60_000)
        );
        let failed = (0..100).any(|_| acc.feed_line(&line).is_err());
        assert!(failed, "6 MB of reply text was accepted");
    }

    #[test]
    fn a_stream_cannot_open_unbounded_tool_calls() {
        let mut acc = StreamAccumulator::default();
        let failed = (0..1000).any(|i| {
            let line = format!(
                r#"data: {{"choices":[{{"delta":{{"tool_calls":[{{"index":{i},"function":{{"name":"a"}}}}]}}}}]}}"#
            );
            acc.feed_line(&line).is_err()
        });
        assert!(failed, "1000 tool calls were accepted");
    }

    #[test]
    fn a_stream_that_ends_before_it_is_finished_is_an_error() {
        let mut acc = StreamAccumulator::default();
        acc.feed_line(r#"data: {"choices":[{"delta":{"content":"The answer is"}}]}"#)
            .unwrap();
        assert!(matches!(
            acc.check_whole(false),
            Err(LlmError::Malformed(_))
        ));
        // [DONE] or a finish reason makes it whole.
        assert!(acc.check_whole(true).is_ok());
        acc.feed_line(r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#)
            .unwrap();
        assert!(acc.check_whole(false).is_ok());
    }

    #[test]
    fn a_reply_cut_at_the_length_limit_in_a_tool_call_is_an_error() {
        let mut acc = StreamAccumulator::default();
        acc.feed_line(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"f","arguments":"{\"x\":"}}]},"finish_reason":"length"}]}"#,
        )
        .unwrap();
        assert!(acc.check_whole(true).is_err());
        let body = r#"{"choices":[{"message":{"tool_calls":[{"id":"a","function":{"name":"f","arguments":"{"}}]},"finish_reason":"length"}]}"#;
        assert!(matches!(
            parse_completion(body),
            Err(LlmError::Malformed(_))
        ));
        let text_only = r#"{"choices":[{"message":{"content":"long"},"finish_reason":"length"}]}"#;
        assert!(parse_completion(text_only).is_ok());
    }

    // Some servers send tool-call deltas with no `index`; each new id or name starts a new call.
    #[test]
    fn streamed_tool_calls_without_an_index_are_not_merged() {
        let mut acc = StreamAccumulator::default();
        for l in [
            r#"data: {"choices":[{"delta":{"tool_calls":[{"id":"a","function":{"name":"set_timer","arguments":""}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"function":{"arguments":"{\"s\":1}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"id":"b","function":{"name":"get_time","arguments":"{}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"function":{"name":"stop","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#,
        ] {
            acc.feed_line(l).unwrap();
        }
        let c = acc.finish();
        let got: Vec<(&str, &str, &str)> = c
            .tool_calls
            .iter()
            .map(|t| (t.id.as_str(), t.name.as_str(), t.arguments.as_str()))
            .collect();
        assert_eq!(got[0], ("a", "set_timer", "{\"s\":1}"));
        assert_eq!(got[1], ("b", "get_time", "{}"));
        assert_eq!((got[2].1, got.len()), ("stop", 3));
    }

    #[test]
    fn repeated_tool_call_ids_are_made_unique() {
        let body = r#"{"choices":[{"message":{"tool_calls":[
            {"id":"x","function":{"name":"a","arguments":"{}"}},
            {"id":"x","function":{"name":"b","arguments":"{}"}},
            {"id":"x_2","function":{"name":"c","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#;
        let c = parse_completion(body).unwrap();
        let ids: Vec<&str> = c.tool_calls.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            (ids[0], ids[2]),
            ("x", "x_2"),
            "the provider's ids are kept"
        );
        // The repeat gets a fresh id of the nine-alphanumeric shape, not a suffix that would break it.
        assert!(well_formed(ids[1]), "{ids:?}");
        assert!(ids[1] != "x" && ids[1] != "x_2", "{ids:?}");
    }

    // A hostile or spoofed model endpoint cannot hold the runtime with a reply of thousands of tiny calls that
    // repeat one id: more calls than a streamed reply may open is an error, and the work on the ids is linear.
    #[test]
    fn a_reply_with_too_many_tool_calls_is_refused() {
        let call = r#"{"id":"a","function":{"name":"x"}}"#;
        let body = |n: usize| {
            format!(
                r#"{{"choices":[{{"message":{{"tool_calls":[{}]}}}}]}}"#,
                vec![call; n].join(",")
            )
        };
        let started = std::time::Instant::now();
        assert!(matches!(
            parse_completion(&body(29_000)),
            Err(LlmError::Malformed(e)) if e == "too many tool calls"
        ));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        // At the cap, every repeat of the one id gets an id of its own.
        let c = parse_completion(&body(MAX_STREAMED_CALLS)).unwrap();
        let ids: HashSet<&str> = c.tool_calls.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids.len(), MAX_STREAMED_CALLS);
        assert!(ids.contains("a"));
        assert!(
            c.tool_calls[1..].iter().all(|t| well_formed(&t.id)),
            "{ids:?}"
        );
    }
}
