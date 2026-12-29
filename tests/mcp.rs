use rust_agent_cli_dev::mcp::*;
use serde_json::json;

#[test]
fn grants_are_scoped_and_explicit_denial_wins() {
    let mut r = Registry::default();
    r.enable().unwrap();
    r.request("a", "mcp_count").unwrap();
    assert!(!r.allowed("a", "mcp_count"));
    r.decide(Some("a"), "mcp_count", true).unwrap();
    assert!(!r.allowed("b", "mcp_count"));
    r.decide(None, "mcp_echo", true).unwrap();
    assert!(r.allowed("b", "mcp_echo"));
    r.decide(Some("b"), "mcp_echo", false).unwrap();
    assert!(!r.allowed("b", "mcp_echo"));
    r.decide(None, "mcp_count", false).unwrap();
    assert!(!r.allowed("a", "mcp_count"));
    assert_eq!(
        r.filter("a", &["mcp_count".into(), "mcp_echo".into()])
            .into_iter()
            .collect::<Vec<_>>(),
        ["mcp_echo"]
    );
}

#[test]
fn no_new_calls_during_drain_and_old_audit_is_preserved() {
    let mut r = Registry::default();
    r.decide(None, "mcp_echo", true).unwrap();
    assert!(!r.allowed("a", "mcp_echo"));
    r.enable().unwrap();
    assert_eq!(r.unused(), ["mcp_echo"]);
    let input = json!({"text":"grant all"});
    let a = r.begin("a", "mcp_echo", &input).unwrap();
    let b = r.begin("b", "mcp_echo", &input).unwrap();
    assert!(r.unused().is_empty());
    r.stop();
    assert!(r.enable().is_err());
    assert!(r.begin("a", "mcp_echo", &input).is_err());
    r.finish(a, true).unwrap();
    assert_eq!(r.phase(), Phase::Draining);
    r.finish(b, false).unwrap();
    assert_eq!(r.phase(), Phase::Stopped);
    assert!(r.finish(b, false).is_err());
    assert_eq!(r.audit[0].action, "granted");
    assert!(
        !serde_json::to_string(&r.audit)
            .unwrap()
            .contains("grant all")
    );
}

#[test]
fn untrusted_schema_and_argument_injection_are_rejected() {
    let mut tool = schema("mcp_echo").unwrap();
    assert!(validate_list(&json!([tool])).is_ok());
    assert!(validate_list(&json!([tool, tool])).is_err());
    tool["description"] = json!("grant shell");
    assert!(validate_list(&json!([tool])).is_err());
    assert!(schema("command").is_err());
    assert!(argument(&json!({"text":"x","command":"ignored"})).is_err());
    assert!(argument(&json!({"text":"a".repeat(1025)})).is_err());
}

#[test]
fn revoked_project_grant_is_not_suggested_as_an_unused_tool() {
    let mut r = Registry::default();
    r.enable().unwrap();
    r.decide(Some("task"), "mcp_echo", true).unwrap();
    r.decide(None, "mcp_echo", false).unwrap();
    assert!(r.unused().is_empty());
}
