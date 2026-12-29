use rust_agent_cli_dev::{protocol::Failure, stream::decode};
use serde_json::{Value, json};
use std::io::BufReader;
fn event(delta: Value, finish: Option<&str>) -> String {
    format!(
        "data: {}\r\n\r\n",
        json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
    )
}
const DONE: &str = "data: [DONE]\n\n";

#[test]
fn incremental_text_usage_and_next_turn() {
    let head = event(json!({"content":"早"}), None) + &event(json!({"content":"安"}), Some("stop"));
    let usage = json!({"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":4,"prompt_tokens_details":{"cached_tokens":5},"completion_tokens_details":{"reasoning_tokens":1}}});
    let wire = format!(": ping\n\n{head}data: {usage}\n\n{DONE}{head}{DONE}");
    let mut r = BufReader::with_capacity(1, wire.as_bytes());
    let mut parts = Vec::new();
    let reply = decode(&mut r, &mut |p| {
        parts.push(p.to_owned());
        Ok(())
    })
    .unwrap();
    assert_eq!(parts, ["早", "安"]);
    let u = reply.usage.unwrap();
    assert_eq!(
        (u.input, u.output, u.cached, u.reasoning),
        (9, 4, Some(5), Some(1))
    );
    assert!(decode(&mut r, &mut |_| Ok(())).unwrap().usage.is_none());
}

#[test]
fn interleaved_calls_return_in_index_order() {
    let first = event(
        json!({"tool_calls":[
            {"index":1,"id":"b","type":"function","function":{"name":"read","arguments":"{"}},
            {"index":0,"id":"a","function":{"name":"command","arguments":"{}"}}
        ]}),
        None,
    );
    let last = event(
        json!({"tool_calls":[{"index":1,"function":{"arguments":"\"path\":\"note\"}"}}]}),
        Some("tool_calls"),
    );
    let wire = first + &last + DONE;
    let r = decode(&mut wire.as_bytes(), &mut |_| Ok(())).unwrap();
    assert_eq!(r.calls[0].id, "a");
    assert_eq!(r.calls[1].arguments, r#"{"path":"note"}"#);
}

#[test]
fn rejects_bad_or_partial_responses() {
    let finish = event(json!({}), Some("stop"));
    let invalid = event(
        json!({"tool_calls":[{"index":0,"id":"a","function":{"name":"create","arguments":"{"}}]}),
        Some("tool_calls"),
    );
    for s in [
        DONE.into(),
        finish.clone(),
        finish.clone() + &finish + DONE,
        invalid + DONE,
        event(json!({}), Some("length")) + DONE,
        "data: bad\n\n".into(),
        finish
            + "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":0,\"prompt_tokens_details\":{\"cached_tokens\":2}}}\n\n"
            + DONE,
    ] {
        assert_eq!(
            decode(&mut s.as_bytes(), &mut |_| Ok(())).unwrap_err(),
            Failure::Stream
        );
    }
    let flood = ": padding\n".repeat(110000);
    assert_eq!(
        decode(&mut flood.as_bytes(), &mut |_| Ok(())).unwrap_err(),
        Failure::Limit
    );
}

#[test]
fn http_byte_splits_and_final_usage() {
    let payload = "event: message\r\ndata: {\"model\":\"custom\",\"choices\":\r\ndata: [{\"index\":0,\"delta\":{\"content\":\"中\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":4,\"prompt_cache_hit_tokens\":3}}\r\n\r\n";
    let wire = format!("{payload}{DONE}");
    let mut d = rust_agent_cli_dev::stream::Decoder::default();
    let mut output = String::new();
    for (i, b) in wire.as_bytes().iter().enumerate() {
        let result = d
            .feed(&[*b], Some("custom"), &mut |s| {
                output.push_str(s);
                Ok(())
            })
            .unwrap();
        assert_eq!(result.is_some(), i + 1 == wire.len());
        if let Some(reply) = result {
            let u = reply.usage.unwrap();
            assert_eq!((u.cached, u.reasoning), (Some(3), None));
        }
    }
    assert_eq!(output, "中");
}

#[test]
fn reject_switched_model_and_conflicting_counters() {
    use rust_agent_cli_dev::stream::Decoder;
    for value in [
        json!({"model":"other","choices":[{"index":0,"delta":{"content":"reject"},"finish_reason":"stop"}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":1,"prompt_cache_hit_tokens":1,"prompt_tokens_details":{"cached_tokens":2}}}),
    ] {
        let wire = format!("data: {value}\n\n{DONE}");
        assert_eq!(
            Decoder::default()
                .feed(wire.as_bytes(), Some("custom"), &mut |_| panic!())
                .unwrap_err(),
            Failure::Stream
        );
    }
}
