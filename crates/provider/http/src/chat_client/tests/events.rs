use crate::chat_client::{ChatStreamDecoder, ReasoningField};
use miso_core::provider::types::{
    ProviderError, ProviderEvent, ProviderReasoningItem, ProviderUsage, StopReason, TokenCounts,
};
use serde_json::{Value, json};

fn sse(chunk: Value) -> String {
    format!("data: {chunk}\n\n")
}

fn choice(delta: Value, finish: Value) -> Value {
    json!({"choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
}

fn delta(delta: Value) -> String {
    sse(choice(delta, Value::Null))
}

fn finish(reason: &str) -> String {
    sse(choice(json!({}), json!(reason)))
}

fn tool(index: u64, id: Option<&str>, name: Option<&str>, args: &str) -> Value {
    let mut call = json!({"index": index, "function": {"arguments": args}});
    if let Some(id) = id {
        call["id"] = json!(id);
        call["type"] = json!("function");
    }
    if let Some(name) = name {
        call["function"]["name"] = json!(name);
    }
    call
}

/// Runs raw SSE bytes through a fresh decoder, then signals end of stream.
fn decode_chunks(chunks: &[&[u8]]) -> Vec<ProviderEvent> {
    let mut decoder = ChatStreamDecoder::new(None);
    let mut events: Vec<_> = chunks
        .iter()
        .flat_map(|chunk| decoder.push_bytes(chunk))
        .collect();
    events.extend(decoder.finish());
    events
}

fn decode(stream: &str) -> Vec<ProviderEvent> {
    decode_chunks(&[stream.as_bytes()])
}

fn decode_with_reasoning_field(
    reasoning_field: Option<ReasoningField>,
    stream: &str,
) -> Vec<ProviderEvent> {
    let mut decoder = ChatStreamDecoder::new(reasoning_field);
    let mut events = decoder.push_bytes(stream.as_bytes());
    events.extend(decoder.finish());
    events
}

fn started(id: &str, name: &str) -> ProviderEvent {
    ProviderEvent::ToolCallStarted {
        item_id: id.into(),
        call_id: id.into(),
        name: name.into(),
    }
}

fn args_delta(id: &str, delta: &str) -> ProviderEvent {
    ProviderEvent::ToolCallArgumentsDelta {
        item_id: id.into(),
        delta: delta.into(),
    }
}

fn args_done(id: &str, arguments: &str) -> ProviderEvent {
    ProviderEvent::ToolCallArgumentsDone {
        item_id: id.into(),
        arguments: arguments.into(),
    }
}

fn done(stop_reason: StopReason) -> ProviderEvent {
    ProviderEvent::Done { stop_reason }
}

fn reasoning_started() -> ProviderEvent {
    ProviderEvent::ReasoningStarted { provider_id: None }
}

fn reasoning_summary(delta: &str) -> ProviderEvent {
    ProviderEvent::ReasoningSummaryDelta {
        provider_id: None,
        delta: delta.into(),
    }
}

fn reasoning_done(summary: &str) -> ProviderEvent {
    ProviderEvent::ReasoningDone(ProviderReasoningItem {
        provider_id: None,
        summaries: vec![summary.into()],
        content: Vec::new(),
        encrypted_content: None,
    })
}

fn usage(prompt: u64, cached: Option<u64>, completion: u64) -> Value {
    let mut usage = json!({"prompt_tokens": prompt, "completion_tokens": completion});
    if let Some(cached) = cached {
        usage["prompt_tokens_details"] = json!({"cached_tokens": cached});
    }
    usage
}

fn usage_event(input: u64, cached: u64, output: u64) -> ProviderEvent {
    ProviderEvent::Usage(ProviderUsage {
        tokens: TokenCounts {
            input,
            cached,
            output,
        },
        billed: None,
    })
}

#[test]
fn text_deltas_then_stop() {
    let stream = [
        delta(json!({"role": "assistant", "content": ""})),
        delta(json!({"content": "Hel"})),
        delta(json!({"content": "lo"})),
        finish("stop"),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            ProviderEvent::TextDelta("Hel".into()),
            ProviderEvent::TextDelta("lo".into()),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn interleaved_tool_calls_use_call_id_as_item_id() {
    let stream = [
        delta(json!({"tool_calls": [tool(0, Some("call_a"), Some("read"), "")]})),
        delta(json!({"tool_calls": [tool(1, Some("call_b"), Some("write"), "{\"x\"")]})),
        delta(json!({"tool_calls": [tool(0, None, None, "{\"p\":1}")]})),
        delta(json!({"tool_calls": [tool(1, None, None, ":2}")]})),
        finish("tool_calls"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            started("call_a", "read"),
            started("call_b", "write"),
            args_delta("call_b", "{\"x\""),
            args_delta("call_a", "{\"p\":1}"),
            args_delta("call_b", ":2}"),
            args_done("call_a", "{\"p\":1}"),
            args_done("call_b", "{\"x\":2}"),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn first_fragment_may_carry_arguments() {
    let stream = [
        delta(json!({"tool_calls": [tool(0, Some("call_a"), Some("read"), "{}")]})),
        finish("stop"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            started("call_a", "read"),
            args_delta("call_a", "{}"),
            args_done("call_a", "{}"),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn separate_streams_reusing_index_zero_get_distinct_item_ids() {
    let one = [
        delta(json!({"tool_calls": [tool(0, Some("call_1"), Some("read"), "{}")]})),
        finish("tool_calls"),
    ]
    .concat();
    let two = [
        delta(json!({"tool_calls": [tool(0, Some("call_2"), Some("read"), "{}")]})),
        finish("tool_calls"),
    ]
    .concat();

    let item_ids: Vec<_> = [decode(&one), decode(&two)]
        .concat()
        .into_iter()
        .filter_map(|event| match event {
            ProviderEvent::ToolCallStarted { item_id, .. } => Some(item_id),
            _ => None,
        })
        .collect();

    assert_eq!(item_ids, vec!["call_1", "call_2"]);
}

#[test]
fn length_finish_is_done_length_without_closing_calls() {
    let stream = [
        delta(json!({"tool_calls": [tool(0, Some("call_a"), Some("read"), "{\"p")]})),
        finish("length"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            started("call_a", "read"),
            args_delta("call_a", "{\"p"),
            done(StopReason::Length),
        ]
    );
}

#[test]
fn unknown_finish_reason_closes_calls_then_other() {
    let stream = [
        delta(json!({"tool_calls": [tool(0, Some("call_a"), Some("read"), "{}")]})),
        finish("content_filter"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            started("call_a", "read"),
            args_delta("call_a", "{}"),
            args_done("call_a", "{}"),
            done(StopReason::Other),
        ]
    );
}

#[test]
fn done_sentinel_without_finish_reason_is_end_turn() {
    let stream = [delta(json!({"content": "hi"})), "data: [DONE]\n\n".into()].concat();

    assert_eq!(
        decode(&stream),
        vec![
            ProviderEvent::TextDelta("hi".into()),
            done(StopReason::EndTurn)
        ]
    );
}

#[test]
fn nothing_follows_done() {
    let stream = [
        finish("stop"),
        "data: [DONE]\n\n".to_string(),
        delta(json!({"content": "late"})),
    ]
    .concat();

    assert_eq!(decode(&stream), vec![done(StopReason::EndTurn)]);
}

#[test]
fn eof_without_finish_reason_or_done_is_an_error() {
    let events = decode(&delta(json!({"content": "hi"})));

    assert_eq!(events.len(), 2);
    assert_eq!(events[0], ProviderEvent::TextDelta("hi".into()));
    assert!(matches!(
        events[1],
        ProviderEvent::Error(ProviderError::Network { .. })
    ));
}

#[test]
fn eof_inside_a_frame_is_a_parse_error() {
    let events = decode("data: {\"choices\":");

    assert!(matches!(
        events.as_slice(),
        [ProviderEvent::Error(ProviderError::Parse(_))]
    ));
}

#[test]
fn error_chunk_is_an_api_error() {
    let stream = sse(json!({"error": {"message": "rate limited", "code": 429}}));

    assert_eq!(
        decode(&stream),
        vec![ProviderEvent::Error(ProviderError::Api {
            message: "rate limited".into(),
            status_code: None,
            error_code: Some("429".into()),
            refusal: None,
        })]
    );
}

#[test]
fn first_fragment_without_id_or_name_is_a_parse_error() {
    for call in [
        tool(0, None, Some("read"), "{}"),
        tool(0, Some("call_a"), None, "{}"),
    ] {
        let events = decode(&delta(json!({"tool_calls": [call]})));

        assert!(
            matches!(
                events.as_slice(),
                [ProviderEvent::Error(ProviderError::Parse(_))]
            ),
            "{events:?}"
        );
    }
}

#[test]
fn invalid_json_is_a_parse_error() {
    let events = decode("data: {not json}\n\n");

    assert!(matches!(
        events.as_slice(),
        [ProviderEvent::Error(ProviderError::Parse(_))]
    ));
}

#[test]
fn incomplete_usage_is_ignored() {
    let stream = [
        sse(json!({"choices": [], "usage": {"prompt_tokens": 1}})),
        delta(json!({"content": null})),
        delta(json!({"content": "ok"})),
        finish("stop"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            ProviderEvent::TextDelta("ok".into()),
            done(StopReason::EndTurn)
        ]
    );
}

#[test]
fn reasoning_field_becomes_a_reasoning_summary() {
    let stream = [
        delta(json!({"reasoning": "weighing"})),
        delta(json!({"reasoning": " options"})),
        finish("stop"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            reasoning_started(),
            reasoning_summary("weighing"),
            reasoning_summary(" options"),
            reasoning_done("weighing options"),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn reasoning_content_field_becomes_a_reasoning_summary() {
    let stream = [
        delta(json!({"reasoning_content": "thinking"})),
        finish("stop"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            reasoning_started(),
            reasoning_summary("thinking"),
            reasoning_done("thinking"),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn reasoning_field_restricts_reading_to_that_field() {
    let stream = [
        delta(json!({"reasoning": "from reasoning", "reasoning_content": "from content"})),
        finish("stop"),
    ]
    .concat();

    assert_eq!(
        decode_with_reasoning_field(Some(ReasoningField::ReasoningContent), &stream),
        vec![
            reasoning_started(),
            reasoning_summary("from content"),
            reasoning_done("from content"),
            done(StopReason::EndTurn),
        ]
    );
    assert_eq!(
        decode_with_reasoning_field(Some(ReasoningField::Reasoning), &stream),
        vec![
            reasoning_started(),
            reasoning_summary("from reasoning"),
            reasoning_done("from reasoning"),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn a_chunk_without_a_reasoning_field_emits_no_reasoning_event() {
    let stream = [
        delta(json!({"role": "assistant", "content": ""})),
        delta(json!({"content": "hello"})),
        finish("stop"),
    ]
    .concat();

    let events = decode(&stream);
    assert!(
        !events.iter().any(|event| matches!(
            event,
            ProviderEvent::ReasoningStarted { .. }
                | ProviderEvent::ReasoningSummaryDelta { .. }
                | ProviderEvent::ReasoningDone(_)
        )),
        "{events:?}"
    );
    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("hello".into()),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn reasoning_interleaves_with_text_and_tool_calls() {
    let stream = [
        delta(json!({"reasoning_content": "first"})),
        delta(json!({"content": "hello"})),
        delta(json!({"reasoning_content": "second"})),
        delta(json!({"tool_calls": [tool(0, Some("call_a"), Some("read"), "{}")]})),
        finish("tool_calls"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            reasoning_started(),
            reasoning_summary("first"),
            reasoning_done("first"),
            ProviderEvent::TextDelta("hello".into()),
            reasoning_started(),
            reasoning_summary("second"),
            reasoning_done("second"),
            started("call_a", "read"),
            args_delta("call_a", "{}"),
            args_done("call_a", "{}"),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn usage_in_a_chunk_with_empty_choices_is_emitted() {
    let stream = [
        delta(json!({"content": "hi"})),
        finish("stop"),
        sse(json!({"choices": [], "usage": usage(100, Some(40), 50)})),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            ProviderEvent::TextDelta("hi".into()),
            usage_event(100, 40, 50),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn usage_in_the_chunk_that_ends_the_message_comes_before_done() {
    let end = json!({
        "choices": [{"index": 0, "delta": {"content": "!"}, "finish_reason": "stop"}],
        "usage": usage(100, Some(10), 50),
    });
    let stream = [
        delta(json!({"content": "hi"})),
        sse(end),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            ProviderEvent::TextDelta("hi".into()),
            ProviderEvent::TextDelta("!".into()),
            usage_event(100, 10, 50),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn a_stream_without_usage_emits_no_usage_event() {
    let stream = [delta(json!({"content": "hi"})), finish("stop")].concat();

    assert_eq!(
        decode(&stream),
        vec![
            ProviderEvent::TextDelta("hi".into()),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn usage_on_the_error_chunk_itself_counts() {
    let stream = [
        sse(json!({"choices": [], "usage": usage(100, None, 50)})),
        sse(json!({"error": {"message": "overloaded"}, "usage": usage(200, None, 60)})),
    ]
    .concat();

    let events = decode(&stream);

    assert_eq!(events[0], usage_event(200, 0, 60), "{events:?}");
    assert!(matches!(events[1], ProviderEvent::Error(_)), "{events:?}");
}

/// Some providers send a running total with every chunk.
#[test]
fn the_last_usage_is_the_one_reported_just_before_the_end() {
    let chunks = [
        delta(json!({"content": "hi"})),
        sse(json!({"choices": [], "usage": usage(100, None, 50)})),
        sse(json!({"choices": [], "usage": usage(200, None, 60)})),
        // Not a whole usage, so it does not replace one.
        sse(json!({"choices": [], "usage": {"prompt_tokens": 300}})),
    ]
    .concat();
    for (end, last) in [
        (finish("stop"), Some(done(StopReason::EndTurn))),
        (
            [finish("stop"), "data: [DONE]\n\n".to_string()].concat(),
            Some(done(StopReason::EndTurn)),
        ),
        (sse(json!({"error": {"message": "overloaded"}})), None),
        (String::new(), None),
    ] {
        let events = decode(&format!("{chunks}{end}"));

        assert_eq!(events[0], ProviderEvent::TextDelta("hi".into()));
        assert_eq!(events[1], usage_event(200, 0, 60), "{events:?}");
        assert_eq!(events.len(), 3, "{events:?}");
        match last {
            Some(last) => assert_eq!(events[2], last),
            None => assert!(matches!(events[2], ProviderEvent::Error(_)), "{events:?}"),
        }
    }
}

#[test]
fn chunks_split_across_byte_boundaries_still_decode() {
    let stream = [
        delta(json!({"content": "héllo"})),
        delta(json!({"tool_calls": [tool(0, Some("call_a"), Some("read"), "{}")]})),
        finish("stop"),
    ]
    .concat();
    let whole = decode(&stream);
    let pieces: Vec<&[u8]> = stream.as_bytes().chunks(3).collect();

    assert_eq!(decode_chunks(&pieces), whole);
    assert_eq!(whole.last(), Some(&done(StopReason::EndTurn)));
}

fn tool_no_index(id: Option<&str>, name: Option<&str>, args: &str) -> Value {
    let mut call = tool(0, id, name, args);
    call.as_object_mut().unwrap().remove("index");
    call
}

#[test]
fn parallel_calls_without_index_stay_separate() {
    let stream = [
        delta(json!({"tool_calls": [tool_no_index(Some("call_a"), Some("read"), "{\"p\":1}")]})),
        delta(json!({"tool_calls": [tool_no_index(Some("call_b"), Some("write"), "{\"q\":2}")]})),
        finish("tool_calls"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            started("call_a", "read"),
            args_delta("call_a", "{\"p\":1}"),
            started("call_b", "write"),
            args_delta("call_b", "{\"q\":2}"),
            args_done("call_a", "{\"p\":1}"),
            args_done("call_b", "{\"q\":2}"),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn same_index_with_a_different_id_opens_a_new_call() {
    let stream = [
        delta(json!({"tool_calls": [tool(0, Some("call_a"), Some("read"), "{}")]})),
        delta(json!({"tool_calls": [tool(0, Some("call_b"), Some("write"), "{}")]})),
        finish("tool_calls"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            started("call_a", "read"),
            args_delta("call_a", "{}"),
            started("call_b", "write"),
            args_delta("call_b", "{}"),
            args_done("call_a", "{}"),
            args_done("call_b", "{}"),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn fragment_without_index_or_id_continues_the_last_call() {
    let stream = [
        delta(json!({"tool_calls": [tool_no_index(Some("call_a"), Some("read"), "")]})),
        delta(json!({"tool_calls": [tool_no_index(Some("call_b"), Some("write"), "{\"x\"")]})),
        delta(json!({"tool_calls": [tool_no_index(None, None, ":1}")]})),
        finish("stop"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            started("call_a", "read"),
            started("call_b", "write"),
            args_delta("call_b", "{\"x\""),
            args_delta("call_b", ":1}"),
            args_done("call_a", "{}"),
            args_done("call_b", "{\"x\":1}"),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn fragment_without_index_or_id_and_no_open_call_is_a_parse_error() {
    let events = decode(&delta(
        json!({"tool_calls": [tool_no_index(None, None, "{}")]}),
    ));

    assert!(
        matches!(
            events.as_slice(),
            [ProviderEvent::Error(ProviderError::Parse(_))]
        ),
        "{events:?}"
    );
}

#[test]
fn call_with_no_arguments_closes_with_empty_object() {
    let stream = [
        delta(json!({"tool_calls": [tool(0, Some("call_a"), Some("read"), "")]})),
        finish("tool_calls"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            started("call_a", "read"),
            args_done("call_a", "{}"),
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn empty_finish_reason_is_not_terminal() {
    let stream = [
        delta(json!({"content": "a"})),
        finish(""),
        delta(json!({"content": "b"})),
        finish("stop"),
    ]
    .concat();

    assert_eq!(
        decode(&stream),
        vec![
            ProviderEvent::TextDelta("a".into()),
            ProviderEvent::TextDelta("b".into()),
            done(StopReason::EndTurn),
        ]
    );
}
