use super::*;
fn automatic(journal: &Journal) -> (Scope, Automatic) {
    let mut scope = scope();
    let policy = journal
        .set_automatic(&scope.server, &scope.account, &digest(b"login"), 0, true)
        .unwrap();
    scope.automatic = Some(policy.id);
    journal.ensure_automatic(&scope, &policy).unwrap();
    (scope, policy)
}
#[test]
fn automatic_defaults_off_and_preserves_old_finite_keys() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::new(dir.path());
    assert!(journal.automatic().unwrap().is_empty());
    let s = scope();
    let value = serde_json::to_value(&s).unwrap();
    assert!(value.get("automatic").is_none());
    journal
        .set_limit(&s, 0, 50, &digest(b"login"), |_| Ok(()))
        .unwrap();
    assert!(!journal.view(&s).unwrap().unlimited);
}
#[test]
fn automatic_spends_beyond_two_hundred_without_resetting_finite_usage() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::new(dir.path());
    let finite = scope();
    let f = journal
        .set_limit(&finite, 0, 50, &digest(b"login"), |_| Ok(()))
        .unwrap();
    journal
        .reserve(&finite, request(0, 10, f.revision), 1000)
        .unwrap();
    let (s, p) = automatic(&journal);
    for n in 1..=3 {
        let r = journal
            .reserve_automatic(&s, request(n, 100, 1), 1000, Some(&p))
            .unwrap();
        journal
            .dispatch_automatic(&s, &r.request_id, Some(&p), || Ok(()))
            .unwrap();
        journal
            .settle(
                &s,
                &r.request_id,
                Settlement {
                    job: &format!("genjob_{n}"),
                    cost: 100,
                    status: "queued",
                    asset: None,
                    refunded: false,
                },
            )
            .unwrap();
    }
    let view = journal.view(&s).unwrap();
    assert!(view.unlimited);
    assert_eq!(view.spent, 300);
    assert_eq!(journal.view(&finite).unwrap().held, 10);
}
#[test]
fn automatic_has_no_finite_per_step_ceiling_but_still_checks_balance_and_account_holds() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::new(dir.path());
    let (s, p) = automatic(&journal);
    journal
        .reserve_automatic(&s, request(1, 350, 1), 500, Some(&p))
        .unwrap();
    let e = journal
        .reserve_automatic(&s, request(2, 151, 1), 500, Some(&p))
        .unwrap_err();
    assert_eq!(e.code, "GENERATION_BALANCE_HELD");
    assert_eq!(journal.view(&s).unwrap().held, 350);
}
#[test]
fn automatic_disable_then_reenable_never_revives_a_captured_policy() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::new(dir.path());
    let (s, old) = automatic(&journal);
    let disabled = journal
        .set_automatic(
            &s.server,
            &s.account,
            &old.authorization,
            old.revision,
            false,
        )
        .unwrap();
    let new = journal
        .set_automatic(
            &s.server,
            &s.account,
            &old.authorization,
            disabled.revision,
            true,
        )
        .unwrap();
    assert_eq!(new.id, old.id);
    assert_ne!(new.revision, old.revision);
    assert_eq!(
        journal.ensure_automatic(&s, &old).unwrap_err().code,
        "AUTOMATIC_CHANGED"
    );
    assert_eq!(
        journal
            .reserve_automatic(&s, request(1, 10, 1), 100, Some(&old))
            .unwrap_err()
            .code,
        "AUTOMATIC_CHANGED"
    );
    journal.ensure_automatic(&s, &new).unwrap();
    journal
        .reserve_automatic(&s, request(2, 10, 1), 100, Some(&new))
        .unwrap();
}
#[test]
fn automatic_disable_fences_reserved_dispatch_and_keeps_the_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::new(dir.path());
    let (s, p) = automatic(&journal);
    let r = journal
        .reserve_automatic(&s, request(1, 10, 1), 100, Some(&p))
        .unwrap();
    journal
        .set_automatic(&s.server, &s.account, &p.authorization, p.revision, false)
        .unwrap();
    assert_eq!(
        journal
            .dispatch_automatic(&s, &r.request_id, Some(&p), || Ok(()))
            .unwrap_err()
            .code,
        "AUTOMATIC_CHANGED"
    );
    assert_eq!(journal.view(&s).unwrap().held, 10);
    journal.cancel_before_dispatch(&s, &r.request_id).unwrap();
    assert_eq!(journal.view(&s).unwrap().held, 0);
}
#[test]
fn automatic_original_refund_is_once_and_stays_with_its_purse_after_disable() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::new(dir.path());
    let (s, p) = automatic(&journal);
    let r = journal
        .reserve_automatic(&s, request(1, 10, 1), 100, Some(&p))
        .unwrap();
    journal
        .dispatch_automatic(&s, &r.request_id, Some(&p), || Ok(()))
        .unwrap();
    journal
        .settle(
            &s,
            &r.request_id,
            Settlement {
                job: "genjob_original",
                cost: 10,
                status: "queued",
                asset: None,
                refunded: false,
            },
        )
        .unwrap();
    journal
        .set_automatic(&s.server, &s.account, &p.authorization, p.revision, false)
        .unwrap();
    for _ in 0..2 {
        journal
            .settle(
                &s,
                &r.request_id,
                Settlement {
                    job: "genjob_original",
                    cost: 10,
                    status: "failed",
                    asset: None,
                    refunded: true,
                },
            )
            .unwrap();
    }
    let view = journal.view(&s).unwrap();
    assert_eq!(view.spent, 0);
    assert_eq!(view.held, 0);
    assert_eq!(view.requests.len(), 1);
}
#[test]
fn automatic_choice_and_spend_survive_restart_and_credential_regrant() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::new(dir.path());
    let (s, p) = automatic(&journal);
    journal
        .reserve_automatic(&s, request(1, 10, 1), 100, Some(&p))
        .unwrap();
    drop(journal);
    let journal = Journal::new(dir.path());
    let saved = journal.automatic().unwrap().pop().unwrap();
    assert!(saved.enabled);
    assert_eq!(saved.revision, p.revision);
    let changed = journal
        .set_automatic(
            &s.server,
            &s.account,
            &digest(b"new login"),
            saved.revision,
            true,
        )
        .unwrap();
    let view = journal.ensure_automatic(&s, &changed).unwrap();
    assert_eq!(view.held, 10);
    assert_eq!(view.authorization, Some(digest(b"new login")));
    assert_eq!(view.revision, 2);
    assert_eq!(
        journal
            .reserve_automatic(&s, request(2, 10, 2), 100, Some(&saved))
            .unwrap_err()
            .code,
        "AUTOMATIC_CHANGED"
    );
}
#[test]
fn automatic_cannot_be_granted_by_the_finite_limit_api_or_without_its_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::new(dir.path());
    let (s, _) = automatic(&journal);
    assert_eq!(
        journal
            .set_limit(&s, 1, 200, &digest(b"login"), |_| Ok(()))
            .unwrap_err()
            .code,
        "INVALID_PARAMS"
    );
    assert_eq!(
        journal
            .reserve(&s, request(1, 10, 1), 100)
            .unwrap_err()
            .code,
        "AUTOMATIC_CHANGED"
    );
}
#[test]
fn automatic_history_and_legacy_request_lookup_preserve_original_funding_and_native_scope() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::new(dir.path());
    let finite = scope();
    let f = journal
        .set_limit(&finite, 0, 50, &digest(b"login"), |_| Ok(()))
        .unwrap();
    journal
        .reserve(&finite, request(1, 10, f.revision), 1000)
        .unwrap();
    let (s, p) = automatic(&journal);
    journal
        .reserve_automatic(&s, request(2, 10, 1), 1000, Some(&p))
        .unwrap();
    let history = journal.history(&finite, 0).unwrap().0;
    assert_eq!(history.len(), 2);
    assert_eq!(
        history[0]["funding"],
        serde_json::json!({"originalFinite":true})
    );
    assert_eq!(
        history[1]["funding"],
        serde_json::json!({"automaticId":p.id})
    );
    assert_eq!(
        journal
            .original_scope(&s, &request(1, 10, 1).request_id)
            .unwrap(),
        finite
    );
    let mut other = s.clone();
    other.session = "foreign-chat".into();
    assert!(journal.history(&other, 0).unwrap().0.is_empty());
    assert_eq!(
        journal
            .original_scope(&other, &request(1, 10, 1).request_id)
            .unwrap_err()
            .code,
        "REQUEST_NOT_FOUND"
    );
}
