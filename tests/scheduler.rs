use rust_agent_cli_dev::{
    protocol::Plan,
    scheduler::{Graph, Status::*},
};
use serde_json::json;
fn plan() -> Plan {
    Plan::parse(
        json!({"v":1,"max_parallel":2,"agents":[
        {"id":"a","model":"local/one","role":"contract"},
        {"id":"b","model":"local/one","role":"test"},
        {"id":"c","model":"other","role":"build"}],
        "tasks":[
        {"id":"end","agent_id":"a","goal":"ship","depends_on":["middle"]},
        {"id":"first","agent_id":"a","goal":"spec"},
        {"id":"same","agent_id":"a","goal":"isolated"},
        {"id":"middle","agent_id":"b","goal":"check","depends_on":["first"]},
        {"id":"other","agent_id":"b","goal":"independent"},
        {"id":"last","agent_id":"c","goal":"independent"}]})
        .to_string()
        .as_bytes(),
    )
    .unwrap()
}

#[test]
fn stable_admission_cap_and_agent_exclusion() {
    let p = plan();
    let g = Graph::new(&p).unwrap();
    let mut s = [Pending; 6];
    assert_eq!(g.admit(&mut s, 6).unwrap(), [1, 4]);
    assert!(g.admit(&mut s, 6).unwrap().is_empty());
    g.finish(&mut s, 1, Succeeded).unwrap();
    assert_eq!(g.admit(&mut s, 6).unwrap(), [2]);
    g.finish(&mut s, 4, Succeeded).unwrap();
    assert_eq!(g.admit(&mut s, 6).unwrap(), [3]);
    g.finish(&mut s, 3, Succeeded).unwrap();
    assert_eq!(g.admit(&mut s, 6).unwrap(), [5]);
    g.finish(&mut s, 2, Succeeded).unwrap();
    assert_eq!(g.admit(&mut s, 6).unwrap(), [0]);
    assert_eq!(g.parents(0), [3]);
}

#[test]
fn failures_and_cancellations_only_block_descendants() {
    let p = plan();
    let g = Graph::new(&p).unwrap();
    for terminal in [Failed, Cancelled, Conflict] {
        let mut s = [Pending; 6];
        g.admit(&mut s, 1).unwrap();
        g.finish(&mut s, 1, terminal).unwrap();
        assert_eq!(s, [Blocked, terminal, Pending, Blocked, Pending, Pending]);
        assert_eq!(g.admit(&mut s, 6).unwrap(), [2, 4]);
        assert!(g.finish(&mut s, 1, Succeeded).is_err());
    }
    let mut s = [Pending; 6];
    g.finish(&mut s, 1, Cancelled).unwrap();
    assert_eq!(s[0], Blocked);
}

#[test]
fn bad_resume_and_zero_admission() {
    let p = plan();
    let g = Graph::new(&p).unwrap();
    assert!(g.check(&[Pending; 4]).is_err());
    assert!(
        g.check(&[Succeeded, Pending, Pending, Pending, Pending, Pending])
            .is_err()
    );
    assert!(
        g.check(&[Pending, Running, Running, Pending, Pending, Pending])
            .is_err()
    );
    assert!(
        g.check(&[Pending, Running, Pending, Pending, Running, Running])
            .is_err()
    );
    assert!(g.admit(&mut [Pending; 6], 0).unwrap().is_empty());
}
