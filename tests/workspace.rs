mod support;
use rust_agent_cli_dev::workspace::Repo;
use std::fs;
use support::TestRepo;

#[test]
fn same_path_in_two_branches_is_isolated_and_conflict_is_retained() {
    let sandbox = TestRepo::new();
    let repo = Repo::open(&sandbox.0, "trial", true).unwrap();
    let base = repo.base().unwrap();
    let a = repo.add("a", &base).unwrap();
    let b = repo.add("b", &base).unwrap();
    let first = a.create("shared.txt", "left").unwrap();
    assert!(!b.path.join("shared.txt").exists());
    let second = b.create("shared.txt", "right").unwrap();
    let merge = repo.add("review", &base).unwrap();
    assert!(merge.merge(&first).unwrap());
    let before = merge.head().unwrap();
    assert!(!merge.merge(&second).unwrap());
    assert_eq!(before, merge.head().unwrap());
    assert_eq!(merge.conflicts().unwrap(), ["shared.txt"]);
    assert!(repo.diff(&base, &second).unwrap().contains("+right"));
    a.verify(&first).unwrap();
    b.verify(&second).unwrap();
    assert_eq!(repo.base().unwrap(), base);
    assert!(sandbox.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn never_reuses_names_or_overwrites_modified_work() {
    let sandbox = TestRepo::new();
    assert!(Repo::open(&sandbox.0, "../x", true).is_err());
    let repo = Repo::open(&sandbox.0, "trial", true).unwrap();
    assert!(Repo::open(&sandbox.0, "trial", true).is_err());
    let base = repo.base().unwrap();
    let t = repo.add("one", &base).unwrap();
    assert!(repo.add("one", &base).is_err());
    assert!(t.create("base.txt", "bad").is_err());
    assert!(t.create("../bad", "oops").is_err());
    fs::write(t.path.join("base.txt"), "dirty").unwrap();
    assert!(t.verify(&base).is_err());
    assert!(t.merge(&base).is_err());
    assert_eq!(
        fs::read_to_string(t.path.join("base.txt")).unwrap(),
        "dirty"
    );
}
