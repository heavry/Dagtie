use rust_agent_cli_dev::{
    history::*, protocol::Failure, runner::Provider, stream::Reply, summary::*,
};
use serde_json::{Value, json};

fn config() -> Config {
    serde_json::from_value(json!({
    "profile":{"model":"worker","window_tokens":500,"output":100,"margin":10},
    "summary":{"profile":{"model":"tiny","window_tokens":3000,"output":300,"margin":50},"role":"custom-role","retries":1}
})).unwrap()
}
fn turn(text: &str) -> Value {
    json!({"role":"assistant","content":text})
}
fn state() -> State {
    State {
        history: History::from_messages(&[
            json!({"role":"system","content":"rules"}),
            json!({"role":"user","content":"goal"}),
            turn(&"first".repeat(400)),
            turn("recent"),
        ])
        .unwrap(),
        ..State::default()
    }
}
#[derive(Default)]
struct Spy {
    calls: Vec<Value>,
    fail: Option<Failure>,
    bad: bool,
}
impl Provider for Spy {
    fn complete(
        &mut self,
        r: &Value,
        e: &mut dyn FnMut(&str) -> Result<(), Failure>,
    ) -> Result<Reply, Failure> {
        self.calls.push(r.clone());
        if let Some(code) = self.fail.take() {
            return Err(code);
        }
        let mut reply = MockSummary.complete(r, e)?;
        if self.bad {
            reply.text = reply.text.replace("\"sources\":[3]", "\"sources\":[2]");
        }
        Ok(reply)
    }
}

#[test]
fn incremental_model_is_separate_and_keeps_prefix() {
    let cfg = config();
    let mut s = state();
    let mut spy = Spy::default();
    let a = s
        .prepare(&cfg, None, &LocalCounter, false, &mut spy)
        .unwrap();
    assert!(a.after.used < a.before.used);
    assert_eq!(a.revision, 1);
    assert_eq!(spy.calls[0]["model"], "tiny");
    assert_eq!(spy.calls[0]["messages"][0]["content"], "custom-role");
    assert!(spy.calls[0].get("tools").is_none());
    assert_eq!(s.revisions[0].delta.sources, [3]);
    let prefix = s.render(&cfg, None, &LocalCounter).unwrap().0;
    assert_eq!(prefix[1]["content"], "goal");
    s.prepare(&cfg, None, &LocalCounter, false, &mut spy)
        .unwrap();
    assert_eq!(spy.calls.len(), 1);
    s.append(History::from_messages(&[turn(&"second".repeat(310)), turn("latest")]).unwrap())
        .unwrap();
    let a = s
        .prepare(&cfg, None, &LocalCounter, false, &mut spy)
        .unwrap();
    assert_eq!(a.revision, 2);
    assert_eq!(s.revisions[1].delta.sources, [4, 5]);
    assert!(!spy.calls[1].to_string().contains("first"));
    assert_eq!(
        prefix[..3],
        s.render(&cfg, None, &LocalCounter).unwrap().0[..3]
    );
}

#[test]
fn interruption_and_bad_citations_do_not_advance() {
    let mut s = state();
    let save = s.clone();
    for mut spy in [
        Spy {
            bad: true,
            ..Spy::default()
        },
        Spy {
            fail: Some(Failure::Timeout),
            ..Spy::default()
        },
    ] {
        assert!(
            s.prepare(&config(), None, &LocalCounter, false, &mut spy)
                .is_err()
        );
        assert_eq!(s, save);
        assert_eq!(spy.calls.len(), 1);
    }
    let mut spy = Spy {
        fail: Some(Failure::Stream),
        ..Spy::default()
    };
    let a = s
        .prepare(&config(), None, &LocalCounter, false, &mut spy)
        .unwrap();
    assert_eq!(a.summary_attempts, 2);
    assert_eq!(s.revisions.len(), 1);
}

#[test]
fn manual_mode_and_independent_summary_budget() {
    let mut cfg = config();
    cfg.automatic = false;
    let mut s = state();
    let mut spy = Spy::default();
    s.prepare(&cfg, None, &LocalCounter, false, &mut spy)
        .unwrap();
    assert!(spy.calls.is_empty());
    cfg.summary.as_mut().unwrap().profile.window_tokens = Some(400);
    assert!(
        s.prepare(&cfg, None, &LocalCounter, true, &mut spy)
            .is_err()
    );
    assert!(spy.calls.is_empty());
    s.prepare(&config(), None, &LocalCounter, true, &mut spy)
        .unwrap();
    assert_eq!(spy.calls.len(), 1);
    let mut off = config();
    off.summary = None;
    let a = state()
        .prepare(&off, None, &LocalCounter, true, &mut spy)
        .unwrap();
    assert_eq!(a.summary_attempts, 0);
    assert_eq!(spy.calls.len(), 1);
}

#[test]
fn non_saving_summary_keeps_original_and_skips_identical_automatic_retry() {
    let mut s = state();
    s.history.groups[2].messages[0] = turn("short");
    let mut cfg = config();
    cfg.profile.window_tokens = Some(150);
    let mut spy = Spy::default();
    let a = s
        .prepare(&cfg, None, &LocalCounter, false, &mut spy)
        .unwrap();
    assert_eq!(a.summary_attempts, 1);
    assert_eq!(a.before, a.after);
    assert!(s.view.changes.is_empty());
    assert!(s.revisions.is_empty());
    let mut resumed: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    resumed
        .prepare(&cfg, None, &LocalCounter, false, &mut spy)
        .unwrap();
    assert_eq!(spy.calls.len(), 1);
    resumed
        .prepare(&cfg, None, &LocalCounter, true, &mut spy)
        .unwrap();
    assert_eq!(spy.calls.len(), 2);
}

#[test]
fn model_switch_uses_the_new_counter_for_history_and_tools() {
    struct PerModel;
    impl Counter for PerModel {
        fn count(
            &self,
            profile: &rust_agent_cli_dev::context::Profile,
            _: &str,
        ) -> Result<u64, &'static str> {
            Ok(if profile.model == "worker" { 10 } else { 15 })
        }
    }
    let mut cfg = config();
    let s = state();
    let tools = json!([{"name":"read"}]);
    let a = s.render(&cfg, Some(&tools), &PerModel).unwrap().1;
    cfg.profile.model = "different".into();
    let b = s.render(&cfg, Some(&tools), &PerModel).unwrap().1;
    assert_eq!((a.used, a.counts.tools), (40, 10));
    assert_eq!((b.used, b.counts.tools), (60, 15));
}

#[test]
fn failed_tests_and_pinned_contracts_never_enter_summary() {
    let mut s = state();
    s.history.groups.insert(
        2,
        Group {
            messages: vec![turn("critical-contract")],
            pinned: true,
            version: None,
        },
    );
    let mut failure = turn("test-failure");
    failure["status"] = json!("failed");
    s.history.groups.insert(
        3,
        Group {
            messages: vec![failure],
            pinned: false,
            version: None,
        },
    );
    let mut spy = Spy::default();
    let cfg = config();
    s.prepare(&cfg, None, &LocalCounter, false, &mut spy)
        .unwrap();
    let sent = spy.calls[0].to_string();
    assert!(!sent.contains("critical-contract") && !sent.contains("test-failure"));
    let messages = s.render(&cfg, None, &LocalCounter).unwrap().0;
    assert_eq!(messages[2]["content"], "critical-contract");
    assert_eq!(messages[3]["content"], "test-failure");
    assert_eq!(s.revisions[0].delta.sources, [5]);
}
