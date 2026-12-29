use rust_agent_cli_dev::{context::*, history::*};
use serde_json::{Value, json};

fn read(id: &str, version: &str, body: &str) -> Group {
    Group {
        pinned: false,
        version: Some(version.into()),
        messages: vec![
            json!({"role":"assistant","content":"","tool_calls":[{"type":"function","id":id,"function":{"name":"read","arguments":"{\"path\":\"file\"}"}}]}),
            json!({"role":"tool","tool_call_id":id,"content":body}),
        ],
    }
}
fn p() -> Profile {
    serde_json::from_value(json!({"model":"a","window_tokens":250,"output":50,"margin":0})).unwrap()
}

#[test]
fn versioned_reads_preserve_prefix_pairs_and_latest() {
    let text = "abc".repeat(60);
    let mut h = History::from_messages(&[
        json!({"role":"system","content":"rules"}),
        json!({"role":"user","content":"constraints"}),
    ])
    .unwrap();
    h.groups.extend([
        read("1", "v1", &text),
        read("2", "v2", &text),
        read("3", "v1", "changed"),
        read("4", "v1", &text),
    ]);
    let input = Input {
        profile: &p(),
        history: &h,
        tools: None,
        counter: &LocalCounter,
    };
    let mut v = View::default();
    let after = input.prune(&mut v).unwrap();
    assert_eq!(v.changes.len(), 1);
    assert_eq!(v.changes[&3], Change::Duplicate { kept: 6 });
    let (msgs, _) = input.render(&v).unwrap();
    assert_eq!(msgs[0]["content"], "rules");
    assert_eq!(msgs[1]["content"], "constraints");
    History::from_messages(&msgs).unwrap();
    assert_eq!(h.recall(3).unwrap().messages[1]["content"], text);
    assert_eq!(input.prune(&mut v).unwrap(), after);
    assert!(h.recall(0).is_err());
}

#[test]
fn malformed_pairs_and_duplicate_ids_fail() {
    let g = read("x", "v1", "body");
    let mut msgs = g.messages.clone();
    assert!(History::from_messages(&msgs[0..1]).is_err());
    assert!(History::from_messages(&msgs[1..]).is_err());
    msgs.extend(g.messages.clone());
    assert!(History::from_messages(&msgs).is_err());
    msgs.truncate(2);
    msgs[1]["tool_call_id"] = Value::Null;
    assert!(History::from_messages(&msgs).is_err());
}

#[test]
fn long_output_is_reversible_and_critical_facts_stay() {
    let mut h = History {
        groups: (0..4)
            .map(|i| read(&i.to_string(), "revision", &i.to_string().repeat(4000)))
            .collect(),
    };
    h.groups[0].pinned = true;
    h.groups[1].messages[1]["status"] = json!("failed");
    let mut v = View::default();
    let input = Input {
        profile: &p(),
        history: &h,
        tools: None,
        counter: &LocalCounter,
    };
    input.prune(&mut v).unwrap();
    assert_eq!(v.changes.len(), 1);
    assert_eq!(v.changes[&3], Change::LongOutput);
    assert_eq!(
        input.render(&View::default()).unwrap().0[5],
        h.recall(3).unwrap().messages[1]
    );
}
