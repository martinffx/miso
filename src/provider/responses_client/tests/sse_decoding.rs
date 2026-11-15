use super::*;

#[test]
fn parse_sse_message_reads_event_and_data_lines() {
    let message =
        parse_sse_message("event: response\ndata: {\"type\":\"response.completed\"}\n").unwrap();

    assert_eq!(message.event.as_deref(), Some("response"));
    assert_eq!(message.data, "{\"type\":\"response.completed\"}");
}

#[test]
fn parse_sse_message_ignores_event_only_frames() {
    assert!(parse_sse_message("event: ping\n\n").is_none());
}

#[test]
fn sse_decoder_handles_chunked_messages() {
    let mut decoder = SseDecoder::default();
    assert!(
        decoder
            .push(b"data: {\"type\":\"response.output_text.delta\",")
            .unwrap()
            .is_empty()
    );
    let messages = decoder.push(b"\"delta\":\"hi\"}\n\n").unwrap();

    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].data,
        "{\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}"
    );
}

#[test]
fn sse_decoder_rejects_frames_larger_than_buffer_cap() {
    let mut decoder = SseDecoder::default();
    let err = decoder
        .push(&vec![b'x'; MAX_SSE_BUFFER_BYTES + 1])
        .unwrap_err();

    assert_eq!(
        err,
        ProviderError::Parse(format!(
            "OpenAI Responses SSE frame exceeded {MAX_SSE_BUFFER_BYTES} byte buffer limit"
        ))
    );
}
