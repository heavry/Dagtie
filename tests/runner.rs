use rust_agent_cli_dev::{protocol::*, runner::*, stream::*, tools::Grants};
use serde_json::{Value, json};
use std::time::Duration;

fn plan() -> Plan {
    Plan::parse(json!({"v":1,"max_parallel":1,"agents":[{"id":"a","role":"tester","model":"custom"}],"tasks":[{"id":"t","goal":"private goal","agent_id":"a"}]}).to_string().as_bytes()).unwrap()
}

struct Mock;
impl Provider for Mock {
    fn complete(
        &mut self,
        req: &Value,
        emit: &mut dyn FnMut(&str) -> Result<(), Failure>,
    ) -> Result<Reply, Failure> {
        assert_eq!(req["model"], "custom");
        assert_eq!(req["messages"][0]["content"], "tester");
        if req["messages"].as_array().unwrap().len() == 2 {
            return Ok(Reply {
                text: String::new(),
                calls: vec![Call {
                    id: "id1".into(),
                    name: "command".into(),
                    arguments: r#"{"program":"uname"}"#.into(),
                }],
                usage: None,
            });
        }
        assert_eq!(req["tools"].as_array().unwrap().len(), 1);
        assert_eq!(req["messages"][2]["tool_calls"][0]["id"], "id1");
        assert_eq!(req["messages"][3]["tool_call_id"], "id1");
        assert!(!req["messages"][3]["content"].as_str().unwrap().is_empty());
        emit("private text")?;
        Ok(Reply {
            text: "private text".into(),
            calls: vec![],
            usage: Some(Usage {
                input: 5,
                output: 3,
                cached: Some(2),
                reasoning: None,
            }),
        })
    }
}

fn run(allow: bool, max_turns: u32, timeout: u64) -> (Result<Totals, Failure>, Vec<Event>) {
    let mut grants = Grants::default();
    if allow {
        grants.commands.insert("uname".into());
    }
    let mut buf = Vec::new();
    let session = Session {
        plan: &plan(),
        grants: &grants,
        max_turns,
        timeout: Duration::from_secs(timeout),
    };
    let result = session.run(
        &mut Mock,
        &mut Journal::new("test".into(), &mut buf),
        |_| Ok(()),
    );
    let log = String::from_utf8(buf).unwrap();
    for s in ["private", "id1", "uname", "custom"] {
        assert!(!log.contains(s));
    }
    let events: Vec<Event> = log
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    for (i, e) in events.iter().enumerate() {
        assert_eq!(e.seq, i as u64 + 1);
    }
    (result, events)
}

#[test]
fn feedback_and_accounting() {
    let (r, events) = run(true, 2, 5);
    let t = r.unwrap();
    assert_eq!(
        (t.turns, t.known_input, t.known_output, t.unknown_turns),
        (2, 5, 3, 1)
    );
    assert_eq!(events.first().unwrap().data, Data::Started);
    assert_eq!(events.last().unwrap().data, Data::Completed);
    assert!(events.iter().any(|e| e.data == Data::FirstText { turn: 2 }));
}

#[test]
fn refusal_limit_and_timeout_are_terminal() {
    for (allow, turns, secs, code) in [
        (false, 2, 5, Failure::Permission),
        (true, 1, 5, Failure::Limit),
        (true, 2, 0, Failure::Timeout),
    ] {
        let (r, events) = run(allow, turns, secs);
        assert_eq!(r.unwrap_err(), code);
        assert_eq!(events.last().unwrap().data, Data::Failed { code });
        assert!(!events.iter().any(|e| matches!(
            e.data,
            Data::Tool {
                outcome: Outcome::Approved,
                ..
            }
        )));
    }
}

#[derive(Default)]
struct Fault {
    attempts: u32,
    partial: bool,
    cancelled: bool,
}
impl Provider for Fault {
    fn is_http(&self) -> bool {
        true
    }
    fn cancelled(&self) -> bool {
        self.cancelled
    }
    fn retry_delay(&self, _: u32) -> Option<Duration> {
        Some(Duration::ZERO)
    }
    fn complete(
        &mut self,
        _: &Value,
        emit: &mut dyn FnMut(&str) -> Result<(), Failure>,
    ) -> Result<Reply, Failure> {
        self.attempts += 1;
        if self.partial {
            emit("partial")?;
        }
        Err(Failure::RateLimited)
    }
}

#[test]
fn retries_are_bounded_and_never_follow_partial_output_or_cancellation() {
    use rust_agent_cli_dev::{
        billing::{Budget, UsageSource},
        view,
    };
    let session = Session {
        plan: &plan(),
        grants: &Grants::default(),
        max_turns: 1,
        timeout: Duration::from_secs(5),
    };
    for (partial, cancelled, expected) in [(false, false, 3), (true, false, 1), (false, true, 0)] {
        let mut provider = Fault {
            partial,
            cancelled,
            ..Default::default()
        };
        let mut buf = vec![];
        let result = session.run(
            &mut provider,
            &mut Journal::new("test".into(), &mut buf),
            |_| Ok(()),
        );
        assert_eq!(provider.attempts, expected);
        assert_eq!(
            result.unwrap_err(),
            if cancelled {
                Failure::Cancelled
            } else {
                Failure::RateLimited
            }
        );
        let v = view::journal(&buf, "worker", "summary", &Budget::default()).unwrap();
        assert_eq!(v.usage.source, UsageSource::Http);
        assert_eq!(v.usage.project.calls, u64::from(expected));
        if !cancelled {
            assert_eq!(v.usage.project.retries, u64::from(expected - 1));
            assert_eq!(v.usage.project.unknown_cost, u64::from(expected));
            assert_eq!(v.turns[0].retries.len(), (expected - 1) as usize);
        }
    }
}
