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

#[test]
fn health_distinguishes_missing_cache_explicit_zero_and_local_context() {
    use rust_agent_cli_dev::health;
    let count = json!({"counts":{"system":4,"user":2,"tools":9},"output":16,"margin":4,"used":6,"available":100,"target":50,"pressure":"normal"});
    let mut before = count.clone();
    before["used"] = json!(25);
    let raw: String = [
        json!({"kind":"http_started"}),
        json!({"kind":"turn","turn":1}),
        json!({"kind":"context","turn":1,"counter":"estimate","sources":[3],"audit":{"before":before,"pruned":count,"after":count,"revision":1,"summary_attempts":1,"summary_usage":{"input":10,"output":2,"cached":0},"compaction":{"duplicate_reads":1,"long_outputs":0,"summarized_groups":0}}}),
        json!({"kind":"usage","turn":1,"tokens":{"input":100,"output":4,"cached":98}}),
        json!({"kind":"tool","turn":1,"tool":"mcp_echo","index":0,"outcome":"approved"}),
        json!({"kind":"tool","turn":1,"tool":"mcp_echo","index":0,"outcome":"succeeded"}),
        json!({"kind":"turn","turn":2}),
        json!({"kind":"usage","turn":2,"tokens":{"input":900,"output":3}}),
        json!({"kind":"completed"}),
    ].into_iter().enumerate().map(|(i,mut v)|{v["run"]=json!("synthetic");v["v"]=json!(1);v["seq"]=json!(i+1);v["elapsed_ms"]=json!(i);format!("{v}\n")}).collect();
    let out = health::journal(raw.as_bytes(), "worker", "summary", &Budget::default()).unwrap();
    assert_eq!(out["usage"]["source"], "http");
    let cache = &out["usage"]["cache_by_model"]["worker"];
    assert_eq!(cache["observed_hit_bps"], 9800);
    assert_eq!(cache["coverage_of_reported_input_bps"], 1000);
    assert!(cache["all_calls_hit_bps"].is_null());
    assert_eq!(cache["counts"]["calls_missing_cache_field"], 1);
    assert_eq!(
        out["usage"]["cache_by_model"]["summary"]["all_calls_hit_bps"],
        0
    );
    assert!(out["usage"]["usage_by_call_kind"]["summary"]["cost_nusd"].is_null());
    assert_eq!(
        out["context"]["measurements"][0]["counts"]["locally_removed_tokens"],
        19
    );
    assert_eq!(out["context"]["duplicate_read_count"], 1);
    assert_eq!(out["local_tool_outcomes"]["mcp_echo"]["succeeded"], 1);
    assert!(out["tool_external_cost_nusd"].is_null());
    let legacy = health::journal(input().as_bytes(), "old", "summary", &Budget::default()).unwrap();
    assert!(legacy["context"]["duplicate_read_count"].is_null());
    assert_eq!(legacy["usage"]["source"], "mock");
    assert_eq!(legacy["failure"], "tool");
}
