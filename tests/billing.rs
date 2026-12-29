use rust_agent_cli_dev::{billing::*, protocol::Usage};

fn entry(model: &str) -> Entry {
    Entry {
        model: model.into(),
        task: "t".into(),
        agent: "a".into(),
        kind: Kind::Worker,
        attempt: 1,
        reserved_nusd: None,
        charge: Charge::Reserved,
        usage: Some(Usage {
            input: 10,
            output: 5,
            cached: Some(4),
            reasoning: Some(2),
        }),
        work_us: 0,
    }
}
fn rates() -> Budget {
    let mut b = Budget::default();
    for m in ["a", "b"] {
        b.rates.insert(
            m.into(),
            Rate {
                input: 10,
                cached: 1,
                output: 20,
            },
        );
    }
    b
}

#[test]
fn reservation_accounts_for_siblings_cache_and_output_subsets() {
    let mut b = rates();
    let mut ledger = Ledger::default();
    b.project_nusd = Some(328);
    b.model_nusd.insert("a".into(), 164);
    assert_eq!(entry("a").price(&b).unwrap(), Some(164));
    assert_eq!(ledger.reserve(&b, entry("a")).unwrap(), Some(0));
    assert_eq!(ledger.reserve(&b, entry("a")).unwrap(), None);
    assert_eq!(ledger.reserve(&b, entry("b")).unwrap(), Some(1));
    assert_eq!(ledger.reserve(&b, entry("b")).unwrap(), None);
    ledger.settle(0, Charge::Failed, 500).unwrap();
    assert!(ledger.settle(0, Charge::Success, 0).is_err());
    ledger.settle(1, Charge::Success, 450).unwrap();
    ledger.wall_us = 600;
    let r = ledger.report(&b).unwrap();
    assert_eq!(r.project.cost_nusd, Some(328));
    assert_eq!(
        (r.project.failures, r.project.work_us, r.wall_us),
        (1, 950, 600)
    );
}

#[test]
fn unknown_rates_usage_and_cache_are_never_free() {
    let mut b = rates();
    let mut e = entry("a");
    e.usage.as_mut().unwrap().cached = None;
    assert_eq!(e.price(&b).unwrap(), None);
    e.usage = None;
    let mut ledger = Ledger::default();
    ledger.reserve(&b, e.clone()).unwrap();
    ledger.reserve(&b, entry("other")).unwrap();
    let r = ledger.report(&b).unwrap();
    assert_eq!(
        (
            r.project.unknown_cost,
            r.project.unknown_usage,
            r.project.cost_nusd
        ),
        (2, 1, None)
    );
    b.project_nusd = Some(u64::MAX);
    assert_eq!(ledger.reserve(&b, e).unwrap(), None);
}

#[test]
fn overflow_fails_without_mutating_reservations() {
    let mut ledger = Ledger::default();
    let mut e = entry("a");
    e.usage.as_mut().unwrap().output = u64::MAX;
    assert!(ledger.reserve(&rates(), e).is_err());
    assert!(ledger.entries.is_empty());
}

#[test]
fn journal_records_failed_summary_retry_and_separate_worker() {
    use rust_agent_cli_dev::{
        context::{Counts, Pressure, Report as Window},
        protocol::{Data, Event},
        summary::Audit,
    };
    let window = Window {
        counts: Counts::default(),
        used: 0,
        available: Some(100),
        target: Some(55),
        output: 10,
        margin: 1,
        pressure: Pressure::Normal,
    };
    let a = Audit {
        before: window,
        pruned: window,
        after: window,
        revision: 1,
        summary_attempts: 2,
        summary_usage: entry("b").usage,
        compaction: None,
    };
    let events = [
        Data::Started,
        Data::Turn { turn: 1 },
        Data::Context {
            counter: Default::default(),
            turn: 1,
            audit: Box::new(a),
            sources: vec![],
            generation: None,
        },
        Data::Usage {
            turn: 1,
            tokens: entry("a").usage,
        },
        Data::Completed,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, data)| Event {
        v: 1,
        run: "sample".into(),
        seq: i as u64 + 1,
        elapsed_ms: i as u64,
        data,
    });
    let ledger = Ledger::from_events(events, "a", "b").unwrap();
    let r = ledger.report(&rates()).unwrap();
    assert_eq!(
        (r.summaries.calls, r.summaries.retries, r.summaries.failures),
        (2, 1, 1)
    );
    assert_eq!(r.summaries.known_nusd, 164);
    assert_eq!(r.project.known_nusd, 328);
    assert_eq!(r.project.cost_nusd, None);
}

#[test]
fn invalid_summary_output_is_charged_but_unstarted_worker_is_not() {
    use rust_agent_cli_dev::{
        preflight::Preflight,
        protocol::{Data, Event, Failure},
        summary::Config,
    };
    use serde_json::json;
    let mut config: Config = serde_json::from_value(json!({
        "profile":{"model":"a","window_tokens":500,"output":100,"margin":10},
        "summary":{"profile":{"model":"b","window_tokens":4096,"output":1,"margin":32},"role":"x"}
    }))
    .unwrap();
    config.profile.context_k = Some(1);
    let mut engine = Preflight::new(config, None).unwrap();
    let raw = json!({"model":"a","messages":[{"role":"assistant","content":"z".repeat(3000)},{"role":"assistant","content":"recent"}]});
    let mut log = vec![Data::Started, Data::Turn { turn: 1 }];
    let err = engine
        .prepare(&raw, 1, |e| {
            log.push(e);
            Ok(())
        })
        .unwrap_err();
    assert_eq!(err, Failure::Context);
    log.push(Data::Failed { code: err });
    let events = log.into_iter().enumerate().map(|(i, data)| Event {
        v: 1,
        run: "run".into(),
        seq: i as u64 + 1,
        elapsed_ms: 0,
        data,
    });
    let r = Ledger::from_events(events, "a", "b")
        .unwrap()
        .report(&rates())
        .unwrap();
    assert_eq!(
        (
            r.project.calls,
            r.summaries.failures,
            r.summaries.unknown_cost
        ),
        (1, 1, 1)
    );
    assert!(!r.models.contains_key("a"));
}

#[test]
fn http_reservations_cover_siblings_without_inflating_measured_tokens() {
    let mut b = rates();
    b.project_nusd = Some(300);
    let mut ledger = Ledger {
        source: UsageSource::Http,
        ..Ledger::default()
    };
    let pending = |model: &str| {
        let mut request = entry(model);
        request.usage = None;
        request.reserved_nusd = Some(170);
        request
    };
    assert_eq!(ledger.reserve(&b, pending("a")).unwrap(), Some(0));
    assert_eq!(ledger.reserve(&b, pending("b")).unwrap(), None);
    let t = ledger.report(&b).unwrap().project;
    assert_eq!(
        (t.reserved_nusd, t.input, t.calls, t.known_nusd),
        (170, 0, 0, 0)
    );
    ledger.entries[0].usage = entry("a").usage;
    ledger.settle(0, Charge::Success, 200).unwrap();
    let r = ledger.report(&b).unwrap();
    assert_eq!(r.agents["a"].cost_nusd, Some(164));
    assert_eq!(r.project.reserved_nusd, 0);
    assert_eq!(ledger.reserve(&b, pending("b")).unwrap(), None);
    b.project_nusd = Some(334);
    assert_eq!(ledger.reserve(&b, pending("b")).unwrap(), Some(1));
}
