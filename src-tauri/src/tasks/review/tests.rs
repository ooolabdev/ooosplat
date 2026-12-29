use super::*;

fn plan() -> ReviewPlan {
    serde_json::from_value(json!({"goal":"保留楼梯，消除行人"})).unwrap()
}

#[test]
fn limits_are_explicit_and_unknown_plan_fields_are_not_ignored() {
    let plan = plan();
    plan.validate().unwrap();
    assert_eq!(
        (plan.max_retries, plan.timeout_minutes, plan.output.as_str()),
        (2, 30, "ply")
    );
    let valid = serde_json::to_value(&plan).unwrap();
    for (key, value) in [
        ("goal", json!("  ")),
        ("goal", json!("塔".repeat(1025))),
        ("maxRetries", json!(6)),
        ("timeoutMinutes", json!(0)),
        ("timeoutMinutes", json!(1441)),
        ("output", json!("raw")),
    ] {
        let mut bad = valid.clone();
        bad[key] = value;
        assert_eq!(
            serde_json::from_value::<ReviewPlan>(bad)
                .unwrap()
                .validate()
                .unwrap_err()
                .code,
            "INVALID_ARGUMENT"
        );
    }
    assert!(serde_json::from_value::<ReviewPlan>(
        json!({"goal":"publish","agentSession":"not part of a plan"})
    )
    .is_err());
}

#[test]
fn visual_confirmation_and_override_scope_are_stage_specific() {
    let mut request = Decision {
        evidence: "a".repeat(64),
        decision: "approve".into(),
        reason: "Checked source and output".into(),
        patch: None,
        visual: false,
        overrides: Default::default(),
    };
    request.validate("reconstruction").unwrap();
    for stage in ["masks", "delivery"] {
        assert_eq!(
            request.validate(stage).unwrap_err().code,
            "VISUAL_REVIEW_REQUIRED"
        );
    }
    request.decision = "reject".into();
    request.validate("delivery").unwrap();
    request.visual = true;
    request.decision = "retry".into();
    assert!(request.validate("delivery").is_err());
    request.overrides.training_steps = Some(16000);
    request.validate("delivery").unwrap();
    assert!(request.validate("reconstruction").is_err());
    request.overrides.max_features = Some(2000);
    for stage in ["reconstruction", "delivery", "masks"] {
        assert!(request.validate(stage).is_err());
    }
    request.overrides.training_steps = None;
    request.validate("reconstruction").unwrap();
    request.decision = "correct".into();
    request.patch = Some(json!({"view":"front"}));
    assert!(request.validate("masks").is_err());
    request.overrides = Default::default();
    request.validate("masks").unwrap();
    assert!(request.validate("delivery").is_err());
}

#[test]
fn reloading_a_review_cannot_refresh_its_clock_or_retry_budget() {
    let mut review = ReviewState::new(plan());
    let now = Utc::now();
    for (stage, decision) in [
        ("masks", "correct"),
        ("masks", "correct"),
        ("reconstruction", "approve"),
        ("delivery", "retry"),
    ] {
        review.history.push(Record {
            stage: stage.into(),
            decision: decision.into(),
            reason: "Details reviewed".into(),
            at: now,
            run_id: Uuid::new_v4(),
        });
    }
    review.wait(Some("delivery"), now - chrono::Duration::minutes(31));
    let saved = serde_json::to_vec(&review).unwrap();
    let loaded: ReviewState = serde_json::from_slice(&saved).unwrap();
    assert_eq!(loaded.remaining("masks"), 0);
    assert_eq!(loaded.remaining("reconstruction"), 2);
    assert_eq!(loaded.remaining("delivery"), 1);
    assert_eq!(loaded.deadline, review.deadline);
    assert_eq!(loaded.ensure_open().unwrap_err().code, "REVIEW_CLOSED");
}
