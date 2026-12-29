use rust_agent_cli_dev::protocol::*;
use serde_json::{from_value, json, to_value};

fn sample() -> serde_json::Value {
    json!({"v":1,"max_parallel":2,
        "agents":[{"id":"a","role":"设计","model":"local/a","context_k":12},
                  {"id":"b","role":"排版","model":"local/a"}],
        "tasks":[{"id":"first","agent_id":"a","goal":"contract"},
                 {"id":"second","agent_id":"b","goal":"layout","depends_on":["first"]}]})
}

#[test]
fn accepts_custom_roles_and_shared_model() {
    let plan: Plan = from_value(sample()).unwrap();
    assert_eq!(Plan::parse(sample().to_string().as_bytes()).unwrap(), plan);
    assert!(Plan::parse(b"{}").is_err());
    assert_eq!(plan, from_value(to_value(&plan).unwrap()).unwrap());
}

#[test]
fn rejects_bad_graphs_and_settings() {
    for (path, value) in [
        ("/v", json!(2)),
        ("/max_parallel", json!(0)),
        ("/agents/0/context_k", json!(0)),
        ("/agents/0/id", json!("b")),
        ("/tasks/0/id", json!("second")),
        ("/tasks/0/agent_id", json!("missing")),
        ("/tasks/1/depends_on", json!(["missing"])),
        ("/tasks/1/depends_on", json!(["second"])),
        ("/tasks/1/depends_on", json!(["first", "first"])),
    ] {
        let mut plan = sample();
        *plan.pointer_mut(path).unwrap() = value;
        assert!(
            from_value::<Plan>(plan).unwrap().validate().is_err(),
            "{path}"
        );
    }
    let mut cycle = sample();
    cycle["tasks"][0]["depends_on"] = json!(["second"]);
    assert!(from_value::<Plan>(cycle).unwrap().validate().is_err());
}

#[test]
fn window_is_capped_or_unknown() {
    let mut c = Capabilities {
        streaming: true,
        tools: true,
        usage: false,
        window_tokens: Some(10000),
        input_limit: Some(8500),
    };
    assert_eq!(c.input_budget(Some(8), 1000, 100), Some(8092));
    assert_eq!(c.input_budget(Some(256), 1000, 100), Some(8400));
    assert_eq!(c.input_budget(None, 2000, 100), Some(7900));
    assert_eq!(c.input_budget(None, 9999, 100), None);
    c.window_tokens = None;
    assert_eq!(c.input_budget(Some(12), 0, 0), None);
}

#[test]
fn event_schema_preserves_unknown_usage() {
    let e = Event {
        v: VERSION,
        run: "test".into(),
        seq: 1,
        elapsed_ms: 23,
        data: Data::Usage {
            turn: 1,
            tokens: None,
        },
    };
    let v = to_value(&e).unwrap();
    assert_eq!(v["kind"], "usage");
    assert!(v["tokens"].is_null());
    assert_eq!(e, from_value(v).unwrap());
}
