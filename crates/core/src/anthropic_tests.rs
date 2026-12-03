use super::*;
use crate::llm::ToolSpec;

fn req(model: &str, messages: Vec<Message>) -> ChatRequest {
    ChatRequest {
        model: model.into(),
        messages,
        tools: vec![ToolSpec {
            name: "set_timer".into(),
            description: "Set a timer".into(),
            parameters: json!({"properties": {"seconds": {"type": "integer"}}}),
        }],
        max_tokens: 300,
    }
}

fn call(id: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "set_timer".into(),
        arguments: r#"{"seconds": 360}"#.into(),
    }
}

fn feed(acc: &mut Accumulator, lines: &[Value]) -> Vec<Event> {
    let mut out = Vec::new();
    for l in lines {
        out.extend(acc.feed_line(&format!("data: {l}")).unwrap());
    }
    out
}

/// A streamed reply: thinking with a signature, a sentence, then a tool call whose input arrives in pieces.
fn thinking_then_call() -> Vec<Value> {
    vec![
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 100, "cache_creation_input_tokens": 40, "cache_read_input_tokens": 1000, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Six minutes."}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig-abc"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Setting it "}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "now."}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "set_timer", "input": {}}}),
        json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"seconds\""}}),
        json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": ": 360}"}}),
        json!({"type": "content_block_stop", "index": 2}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 57}}),
        json!({"type": "message_stop"}),
    ]
}

// REQ-AST-003: a streamed reply keeps its text, its calls, its thinking (signature included) and its usage.
#[test]
fn a_streamed_reply_with_thinking_and_a_call_is_read_whole() {
    let mut acc = Accumulator::default();
    let events = feed(&mut acc, &thinking_then_call());
    assert_eq!(
        events,
        vec![
            Event::Text("Setting it ".into()),
            Event::Text("now.".into()),
            Event::Done
        ]
    );
    acc.check_whole().unwrap();
    let c = acc.finish();
    assert_eq!(c.text, "Setting it now.");
    assert_eq!(c.finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(
        c.tool_calls,
        vec![ToolCall {
            arguments: r#"{"seconds": 360}"#.into(),
            ..call("toolu_1")
        }]
    );
    let blocks = c.blocks.unwrap();
    assert_eq!(blocks.len(), 3);
    assert_eq!(
        blocks[0],
        json!({"type": "thinking", "thinking": "Six minutes.", "signature": "sig-abc"})
    );
    assert_eq!(blocks[2]["input"], json!({"seconds": 360}));
    let u = c.usage.unwrap();
    // 100 plain + 40 written at 1.25 + 1000 read at 0.1.
    assert_eq!(u.prompt_tokens, 250);
    assert_eq!(u.completion_tokens, 57);
}

#[test]
fn stop_reasons_map_to_the_hosts_words() {
    for (theirs, ours) in [
        ("end_turn", "stop"),
        ("stop_sequence", "stop"),
        ("max_tokens", "length"),
        ("tool_use", "tool_calls"),
    ] {
        let mut acc = Accumulator::default();
        feed(
            &mut acc,
            &[
                json!({"type": "message_delta", "delta": {"stop_reason": theirs}}),
                json!({"type": "message_stop"}),
            ],
        );
        assert_eq!(
            acc.finish().finish_reason.as_deref(),
            Some(ours),
            "{theirs}"
        );
    }
}

#[test]
fn a_refusal_an_error_event_and_a_cut_stream_are_errors() {
    let mut acc = Accumulator::default();
    feed(
        &mut acc,
        &[
            json!({"type": "message_delta", "delta": {"stop_reason": "refusal", "stop_details": {"type": "refusal", "category": "cyber"}}}),
            json!({"type": "message_stop"}),
        ],
    );
    let e = acc.check_whole().unwrap_err();
    assert!(
        matches!(&e, LlmError::Provider(m) if m.contains("declined") && m.contains("cyber")),
        "{e:?}"
    );

    let mut acc = Accumulator::default();
    let e = acc
        .feed_line(r#"data: {"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}"#)
        .unwrap_err();
    assert_eq!(e, LlmError::Provider("Overloaded".into()));

    let mut acc = Accumulator::default();
    feed(&mut acc, &thinking_then_call()[..6]);
    assert!(acc.check_whole().is_err(), "no stop: the stream was cut");

    let mut acc = Accumulator::default();
    let mut lines = thinking_then_call();
    lines[13] = json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"}});
    feed(&mut acc, &lines);
    assert!(acc.check_whole().is_err(), "a call cut off at the limit");
}

#[test]
fn comments_pings_and_unknown_events_are_ignored() {
    let mut acc = Accumulator::default();
    assert!(acc.feed_line("event: ping").unwrap().is_empty());
    assert!(
        acc.feed_line(r#"data: {"type": "ping"}"#)
            .unwrap()
            .is_empty()
    );
    assert!(
        acc.feed_line(r#"data: {"type": "some_future_event", "x": 1}"#)
            .unwrap()
            .is_empty()
    );
    assert!(acc.feed_line("").unwrap().is_empty());
}

// The turn in progress replays the model's own blocks, thinking first and byte for byte; earlier turns send none.
#[test]
fn thinking_goes_back_for_the_turn_in_progress_only() {
    let mut acc = Accumulator::default();
    feed(&mut acc, &thinking_then_call());
    let c = acc.finish();
    let mut reply = Message::assistant_calls(c.text.clone(), c.tool_calls.clone());
    reply.blocks = c.blocks.clone();
    let earlier = Message {
        blocks: c.blocks.clone(),
        ..Message::assistant_calls("Setting it now.", vec![call("toolu_0")])
    };
    let r = req(
        "claude-opus-5-5",
        vec![
            Message::system("You are ClawDot."),
            Message::user("a timer for the eggs"),
            earlier,
            Message::tool_result("toolu_0", "Timer set for 6 minutes."),
            Message::assistant("Done."),
            Message::user("and another for the toast"),
            reply,
            Message::tool_result("toolu_1", "Timer set for 6 minutes."),
        ],
    );
    let b = request_body(&r);
    let msgs = b["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 7, "{msgs:#?}");
    // The earlier turn: no thinking, plain text and the call.
    assert_eq!(msgs[1]["role"], "assistant");
    assert!(
        msgs[1]["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|b| b["type"] != "thinking")
    );
    // The turn in progress: the thinking block first, unchanged.
    assert_eq!(
        msgs[5]["content"][0],
        json!({"type": "thinking", "thinking": "Six minutes.", "signature": "sig-abc"})
    );
    assert_eq!(msgs[5]["content"][2]["id"], "toolu_1");
    assert_eq!(msgs[6]["content"][0]["type"], "tool_result");
    assert_eq!(msgs[6]["content"][0]["tool_use_id"], "toolu_1");
    assert_eq!(b["system"], "You are ClawDot.");
}

// The host may rename a call id that clashed with an earlier one; the replayed block carries the new id.
#[test]
fn a_renamed_call_id_is_laid_over_the_replayed_block() {
    let mut acc = Accumulator::default();
    feed(&mut acc, &thinking_then_call());
    let c = acc.finish();
    let mut reply = Message::assistant_calls(c.text.clone(), vec![call("call00001")]);
    reply.blocks = c.blocks.clone();
    let b = request_body(&req(
        "claude-opus-5-5",
        vec![
            Message::user("eggs"),
            reply,
            Message::tool_result("call00001", "ok"),
        ],
    ));
    let content = b["messages"][1]["content"].as_array().unwrap();
    assert_eq!(content[2]["id"], "call00001");
    assert_eq!(content[2]["input"], json!({"seconds": 360}));
}

#[test]
fn results_of_one_round_share_a_user_message_and_roles_alternate() {
    let b = request_body(&req(
        "claude-haiku-5-5",
        vec![
            Message::user("two timers"),
            Message::assistant_calls("", vec![call("a"), call("b")]),
            Message::tool_result("a", "one"),
            Message::tool_result("b", ""),
            Message::user("thanks"),
        ],
    ));
    let msgs = b["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 3);
    let results = msgs[2]["content"].as_array().unwrap();
    assert_eq!(
        results.len(),
        3,
        "both results and the next words, in one user message"
    );
    assert_eq!(
        results[1]["content"], "(no output)",
        "an empty result is not sent empty"
    );
    assert_eq!(results[2], json!({"type": "text", "text": "thanks"}));
}

#[test]
fn a_history_trimmed_part_way_through_an_exchange_starts_at_the_users_words() {
    let b = request_body(&req(
        "claude-haiku-5-5",
        vec![
            Message::system("s"),
            Message::tool_result("gone", "orphan"),
            Message::assistant("Done."),
            Message::user("what time is it"),
        ],
    ));
    let msgs = b["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["role"], "user");
}

#[test]
fn bad_arguments_tool_schemas_and_the_token_floor() {
    let mut r = req(
        "claude-opus-5-5",
        vec![
            Message::user("x"),
            Message::assistant_calls(
                "",
                vec![ToolCall {
                    arguments: "not json".into(),
                    ..call("a")
                }],
            ),
            Message::tool_result("a", "ok"),
        ],
    );
    r.tools[0].parameters = json!(null);
    let b = request_body(&r);
    assert_eq!(b["messages"][1]["content"][0]["input"], json!({}));
    assert_eq!(b["tools"][0]["input_schema"]["type"], "object");
    assert_eq!(
        b["max_tokens"], THINKING_MIN_TOKENS,
        "thinking counts against the cap"
    );
    assert_eq!(b["thinking"]["type"], "adaptive");
    assert_eq!(
        b["thinking"]["block_binding"]["prefix_mismatch_behavior"],
        "drop_block"
    );
    assert_eq!(b["fallbacks"], "default");
    assert_eq!(b["cache_control"]["type"], "ephemeral");
    assert!(b.get("temperature").is_none());

    // An older model: no thinking, no fallbacks, the host's own cap.
    let b = request_body(&req("claude-haiku-4-5-20251001", vec![Message::user("x")]));
    assert!(b.get("thinking").is_none() && b.get("fallbacks").is_none());
    assert_eq!(b["max_tokens"], 300);
}

#[test]
fn the_beta_header_follows_the_model() {
    assert_eq!(
        betas("claude-opus-5-5").as_deref(),
        Some("thinking-binding-controls-2026-08-01,server-side-fallback-2026-07-01")
    );
    assert_eq!(
        betas("claude-haiku-5-5").as_deref(),
        Some("thinking-binding-controls-2026-08-01")
    );
    assert_eq!(betas("claude-haiku-4-5-20251001"), None);
    assert!(
        !takes_fallbacks("claude-sonnet-5"),
        "only Sonnet 5.5 among the Sonnets"
    );
    assert!(
        is_anthropic_host("API.anthropic.com")
            && !is_anthropic_host("api.anthropic.com.evil.example")
    );
}

#[test]
fn a_whole_message_reads_like_a_streamed_one() {
    let body = json!({
        "type": "message",
        "content": [
            {"type": "thinking", "thinking": "", "signature": "s1"},
            {"type": "text", "text": "Hi."},
            {"type": "tool_use", "id": "toolu_9", "name": "set_timer", "input": {"seconds": 60}}
        ],
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 10, "output_tokens": 5}
    })
    .to_string();
    let c = parse_message(&body).unwrap();
    assert_eq!(c.text, "Hi.");
    assert_eq!(c.tool_calls[0].id, "toolu_9");
    assert_eq!(
        serde_json::from_str::<Value>(&c.tool_calls[0].arguments).unwrap(),
        json!({"seconds": 60})
    );
    assert_eq!(c.blocks.as_ref().unwrap()[0]["signature"], "s1");
    assert_eq!(c.usage.unwrap().prompt_tokens, 10);
    assert!(
        parse_message(r#"{"type":"error","error":{"type":"x","message":"bad key"}}"#)
            .is_err_and(|e| e == LlmError::Provider("bad key".into()))
    );
}
