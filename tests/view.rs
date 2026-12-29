use rust_agent_cli_dev::{billing::Budget, view::journal};
use serde_json::json;
fn input() -> String {
    [
        json!({"kind":"started"}),
        json!({"kind":"turn","turn":1}),
        json!({"kind":"first_text","turn":1}),
        json!({"kind":"usage","turn":1,"tokens":{"input":10,"output":4,"cached":2}}),
        json!({"kind":"tool","turn":1,"index":0,"tool":"read","outcome":"approved"}),
        json!({"kind":"tool","turn":1,"index":0,"tool":"read","outcome":"error"}),
        json!({"kind":"failed","code":"tool"}),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, mut v)| {
        v["run"] = json!("local");
        v["seq"] = json!(i + 1);
        v["v"] = json!(1);
        v["elapsed_ms"] = json!(i * 7);
        format!("{v}\n")
    })
    .collect()
}
#[test]
fn timing_failure_and_unknown_fees() {
    let mut budget = Budget {
        project_nusd: Some(100),
        ..Budget::default()
    };
    let view = journal(input().as_bytes(), "local", "other", &budget).unwrap();
    assert_eq!(view.state, "failed");
    assert_eq!(view.usage.wall_us, 42000);
    assert_eq!(view.turns[0].first_text_ms, Some(7));
    assert_eq!(view.turns[0].tools[0].duration_ms, Some(7));
    assert_eq!(view.remaining_nusd, None);
    budget.rates.insert(
        "local".into(),
        rust_agent_cli_dev::billing::Rate {
            input: 2,
            cached: 1,
            output: 5,
        },
    );
    assert_eq!(
        journal(input().as_bytes(), "local", "other", &budget)
            .unwrap()
            .remaining_nusd,
        Some(62)
    );
}
#[test]
fn tolerate_only_unfinished_tail() {
    let text = input();
    let prefix = text.trim_end().rsplit_once('\n').unwrap().0;
    let partial = format!("{prefix}\n{{\"kind\":");
    let parse = |s: &str| journal(s.as_bytes(), "a", "b", &Budget::default());
    let view = parse(&partial).unwrap();
    assert_eq!(
        (view.state, view.partial_tail, view.event_count),
        ("incomplete", true, 6)
    );
    assert!(parse(&format!("{partial}\n")).is_err());
    assert!(parse(&format!("{text}{{")).is_err());
    assert!(parse(&text.replace("\"seq\":2", "\"seq\":9")).is_err());
    assert!(parse(&text.replace("\"turn\":1", "\"turn\":3")).is_err());
}
