use rust_agent_cli_dev::context::*;
use serde_json::json;

fn profile() -> Profile {
    serde_json::from_value(
        json!({"model":"user/model","window_tokens":1100,"output":80,"margin":20}),
    )
    .unwrap()
}

#[test]
fn thresholds_and_reservations() {
    let p = profile();
    for (history, pressure) in [
        (699, Pressure::Normal),
        (700, Pressure::Prune),
        (849, Pressure::Prune),
        (850, Pressure::Summarize),
        (1000, Pressure::Summarize),
        (1001, Pressure::Over),
    ] {
        let r = p
            .measure(Counts {
                history,
                ..Counts::default()
            })
            .unwrap();
        assert_eq!(r.pressure, pressure);
        assert_eq!(r.target, Some(550));
    }
    let mut custom = p.clone();
    custom.thresholds = Thresholds {
        prune: 60,
        summarize: 75,
        target: 50,
    };
    let r = custom
        .measure(Counts {
            system: 10,
            user: 20,
            tools: 100,
            history: 500,
            summary: 100,
            observations: 50,
        })
        .unwrap();
    assert_eq!(
        (r.used, r.available, r.target, r.pressure),
        (680, Some(900), Some(450), Pressure::Summarize)
    );
}

#[test]
fn model_switch_and_user_k_recompute_budget() {
    let mut p = profile();
    p.context_k = Some(256);
    assert_eq!(p.measure(Counts::default()).unwrap().available, Some(1000));
    p.model = "larger".into();
    p.window_tokens = Some(300000);
    p.input_limit = Some(200000);
    assert_eq!(
        p.measure(Counts::default()).unwrap().available,
        Some(199980)
    );
    p.context_k = Some(13);
    assert_eq!(
        p.measure(Counts::default()).unwrap().available,
        Some(13 * 1024 - 20)
    );
    p.window_tokens = None;
    assert_eq!(
        p.measure(Counts::default()).unwrap().pressure,
        Pressure::Unknown
    );
}

#[test]
fn invalid_profiles_and_overflow_fail_closed() {
    let mut p = profile();
    assert!(
        p.measure(Counts {
            tools: 1000,
            ..Counts::default()
        })
        .is_err()
    );
    assert!(
        p.measure(Counts {
            system: u64::MAX,
            user: 1,
            ..Counts::default()
        })
        .is_err()
    );
    assert!(
        p.measure(Counts {
            tools: u64::MAX,
            ..Counts::default()
        })
        .is_err()
    );
    p.thresholds.prune = 85;
    assert!(p.measure(Counts::default()).is_err());
}
