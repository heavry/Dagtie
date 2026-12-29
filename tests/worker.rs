mod support;
use rust_agent_cli_dev::{
    protocol::Plan,
    scheduler::Status,
    worker::{Fixture, Job, Receipt, read_private},
    workspace::Repo,
};
use std::collections::BTreeMap;
use support::TestRepo;

fn make(i: usize, repo: &Repo) -> Job {
    let plan = Plan::parse(include_bytes!("../examples/plan.json")).unwrap();
    Job {
        team_deltas: vec![],
        shared: None,
        profile: None,
        automatic: true,
        index: i,
        attempt: 1,
        base: repo.base().unwrap(),
        agent: plan.agents[i].clone(),
        task: plan.tasks[i].clone(),
        fixture: Fixture {
            delay_ms: 300,
            ..Fixture::default()
        },
        inputs: vec![],
    }
}

#[test]
fn real_workers_overlap_and_consume_the_same_contract() {
    let sandbox = TestRepo::new();
    let repo = Repo::open(&sandbox.0, "parallel", true).unwrap();
    let mut spec = make(0, &repo);
    spec.fixture = Fixture {
        file: Some("api.txt".into()),
        text: Some("v1".into()),
        note: Some("agreed schema".into()),
        ..Fixture::default()
    };
    let receipt = spec.run(&repo).handoff.unwrap();
    let mut jobs = [make(1, &repo), make(2, &repo)];
    for job in &mut jobs {
        job.inputs = vec![receipt.clone()];
        job.fixture.expect = BTreeMap::from([("api.txt".into(), "v1".into())]);
    }
    let [a, b] = jobs;
    let (x, y) = std::thread::scope(|s| {
        let one = s.spawn(|| a.run(&repo));
        let two = s.spawn(|| b.run(&repo));
        (one.join().unwrap(), two.join().unwrap())
    });
    assert!(x.started_us < y.finished_us && y.started_us < x.finished_us);
    for o in [x, y] {
        assert_eq!(o.status, Status::Succeeded);
        let h = o.handoff.unwrap();
        assert_eq!(h.dependencies, std::slice::from_ref(&receipt.commit));
        let original: Receipt = read_private(&repo.storage.join(&h.source)).unwrap();
        let goal = original.history.recall(2).unwrap().messages[0]["content"]
            .as_str()
            .unwrap();
        assert!(goal.contains("agreed schema") && goal.contains(&receipt.commit));
        assert_eq!(original.handoff, h);
    }
    assert_eq!(sandbox.git(&["branch", "--show-current"]), "main");
    assert!(sandbox.git(&["status", "--porcelain"]).is_empty());
}
#[test]
fn missing_dependency_and_oversized_prompt_fail_without_output() {
    let sandbox = TestRepo::new();
    let repo = Repo::open(&sandbox.0, "errors", true).unwrap();
    let mut a = make(0, &repo);
    a.fixture.expect = BTreeMap::from([("absent".into(), "v1".into())]);
    assert_eq!(a.run(&repo).status, Status::Failed);
    let mut b = make(1, &repo);
    b.task.goal = "x".repeat(10000);
    b.agent.context_k = Some(1);
    b.fixture.delay_ms = 0;
    assert_eq!(b.run(&repo).status, Status::Failed);
    for i in 0..2 {
        let tree = repo.tree(&format!("task-{i}-1")).unwrap();
        tree.verify(&repo.base().unwrap()).unwrap();
    }
}
