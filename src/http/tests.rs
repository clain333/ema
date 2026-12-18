use super::*;
use crate::model::config::ModelProvider;

fn cfg_with_providers() -> Config {
    let mut cfg = Config::default();
    for (id, models) in [
        ("openai", vec!["gpt-4.1-mini", "gpt-4.1"]),
        ("local", vec!["qwen3"]),
    ] {
        cfg.model.providers.insert(
            id.into(),
            ModelProvider {
                name: id.into(),
                base_url: "https://example.test/v1".into(),
                api_key: String::new(),
                has_key: false,
                models: models.into_iter().map(String::from).collect(),
                model_params: std::collections::BTreeMap::new(),
            },
        );
    }
    cfg.model.provider = "openai".into();
    cfg.model.model = "gpt-4.1-mini".into();
    cfg
}

#[test]
fn run_selection_overrides_model_and_effort() {
    let mut cfg = cfg_with_providers();
    apply_run_selection(
        &mut cfg,
        RunSelection {
            provider: Some("local".into()),
            model: Some("qwen3".into()),
            reasoning_effort: Some("high".into()),
        },
    )
    .unwrap();
    assert_eq!(cfg.model.provider, "local");
    assert_eq!(cfg.model.model, "qwen3");
    assert_eq!(cfg.model.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(cfg.model.effective_base_url(), "https://example.test/v1");
}

#[test]
fn run_selection_rejects_a_model_from_another_provider() {
    let mut cfg = cfg_with_providers();
    assert!(apply_run_selection(
        &mut cfg,
        RunSelection {
            provider: Some("local".into()),
            model: Some("gpt-4.1-mini".into()),
            reasoning_effort: None,
        },
    )
    .is_err());
}

#[test]
fn empty_effort_clears_the_override() {
    let mut cfg = cfg_with_providers();
    cfg.model.reasoning_effort = Some("low".into());
    apply_run_selection(
        &mut cfg,
        RunSelection {
            reasoning_effort: Some(String::new()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(cfg.model.reasoning_effort.is_none());
}

#[test]
fn run_selection_effort_overrides_per_model_params() {
    use crate::model::config::ModelParams;
    let mut cfg = cfg_with_providers();
    cfg.model
        .providers
        .get_mut("local")
        .unwrap()
        .model_params
        .insert(
            "qwen3".into(),
            ModelParams {
                reasoning_effort: Some("low".into()),
                ..ModelParams::default()
            },
        );
    cfg.model.provider = "local".into();
    cfg.model.model = "qwen3".into();
    assert_eq!(
        cfg.model.effective_reasoning_effort().as_deref(),
        Some("low")
    );
    apply_run_selection(
        &mut cfg,
        RunSelection {
            provider: Some("local".into()),
            model: Some("qwen3".into()),
            reasoning_effort: Some("high".into()),
        },
    )
    .unwrap();
    assert_eq!(
        cfg.model.effective_reasoning_effort().as_deref(),
        Some("high")
    );

    apply_run_selection(
        &mut cfg,
        RunSelection {
            reasoning_effort: Some(String::new()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(cfg.model.effective_reasoning_effort(), None);
}

#[tokio::test]
async fn dropping_a_pending_approval_removes_it_from_the_map() {
    let approvals = Arc::new(Mutex::new(HashMap::new()));
    let approver = RunApprover {
        approvals: approvals.clone(),
        early: Arc::new(Mutex::new(HashMap::new())),
    };
    let call_id = CallId::from_db("call_pending".to_string());
    let ruling = Ruling {
        effect: crate::model::tool::Effect::Exec,
        decision: crate::model::audit::Decision::Ask,
        rule: "test".into(),
        reason: String::new(),
    };
    let mut fut = Box::pin(approver.approve(&call_id, "write", &Value::Null, &ruling));
    let pending = tokio::time::timeout(std::time::Duration::from_millis(30), &mut fut).await;
    assert!(pending.is_err(), "approver should still be waiting");
    assert!(approvals.lock().await.contains_key("call_pending"));
    drop(fut);
    tokio::task::yield_now().await;
    assert!(
        approvals.lock().await.is_empty(),
        "a dropped waiter must not leave a stale oneshot sender"
    );
}

