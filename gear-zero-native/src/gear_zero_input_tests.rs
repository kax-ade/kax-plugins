//! Controller boundaries tested independently from the host routes and scripted adapter.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

struct Fixture {
    controller: Arc<Controller>,
    directory: tempfile::TempDir,
    binding: InputBinding,
}
impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let controller = Controller::new(directory.path());
        controller.set_enabled(true);
        Self {
            controller,
            directory,
            binding: InputBinding {
                session: "native-chat".into(),
                epoch: 1,
            },
        }
    }
    fn pending(&self, text: &str, limit: u64) -> Uuid {
        let id = Uuid::new_v4();
        self.controller
            .pending(
                Receipt {
                    id,
                    runtime: Uuid::nil(),
                    plugin_generation: 0,
                    epoch: 0,
                    scope: allowance::Scope {
                        server: "https://zero.example".into(),
                        account: "owner-account".into(),
                        session: self.binding.session.clone(),
                        root: self.directory.path().to_str().unwrap().into(),
                        build: None,
                        message: Some(id),
                        automatic: None,
                    },
                    owner: "owner".into(),
                    machine: "machine".into(),
                    text: text.into(),
                    sha256: String::new(),
                    authorization: digest(b"credential"),
                    limit,
                    created: 0,
                    status: Status::Pending,
                    revoked: false,
                },
                &self.binding,
            )
            .unwrap();
        id
    }
    fn begin(&self, receipts: &[Option<Uuid>]) -> InputDelivery {
        let delivery = InputDelivery {
            binding: self.binding.clone(),
            id: Uuid::new_v4(),
        };
        self.controller.begin(&delivery, receipts);
        delivery
    }
    async fn durable(&self) {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if self.controller.fence.lock().unwrap().sessions[&self.binding.session].durable {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("ordered receipt writer must finish");
    }
    fn funding(&self) -> Funding {
        match self.controller.capture(Some(&self.binding.session)) {
            Selection::Message(funding) => funding,
            _ => panic!("expected the accepted current message"),
        }
    }
}

#[tokio::test]
async fn overlapping_acceptances_require_a_new_exact_owner_review() {
    let f = Fixture::new();
    f.controller.start(Arc::new(|_| true));
    let first = f.pending("first exact human words", 50);
    let a = f.begin(&[Some(first)]);
    let second = f.pending("second exact human words", 50);
    let b = f.begin(&[Some(second)]);
    f.controller.accepted(&a);
    assert!(matches!(
        f.controller.capture(Some(&f.binding.session)),
        Selection::Unavailable
    ));
    f.controller.accepted(&b);
    f.durable().await;
    assert!(matches!(
        f.controller.capture(Some(&f.binding.session)),
        Selection::Unavailable
    ));
    let reviewed = f
        .controller
        .review(&f.binding.session, "second exact")
        .unwrap();
    assert_eq!(reviewed.id(), second);
    f.controller.approve(&reviewed, || Ok(())).unwrap();
    assert_eq!(f.funding().id(), second);
    assert!(f
        .controller
        .review(&f.binding.session, "first exact")
        .is_err());
}

#[tokio::test]
async fn a_mixed_flush_cannot_promote_its_sealed_fragment() {
    let f = Fixture::new();
    f.controller.start(Arc::new(|_| true));
    let id = f.pending("reviewed fragment", 50);
    let batch = f.begin(&[Some(id), None]);
    f.controller.accepted(&batch);
    f.durable().await;
    assert_eq!(f.controller.receipt(id).unwrap().status, Status::Accepted);
    assert!(matches!(
        f.controller.capture(Some(&f.binding.session)),
        Selection::Unavailable
    ));
    assert!(f.controller.review(&f.binding.session, "reviewed").is_err());
    assert_eq!(
        f.controller
            .journal
            .view(&f.controller.receipt(id).unwrap().scope)
            .unwrap()
            .limit,
        0
    );
}

#[tokio::test]
async fn old_native_acceptance_can_only_pause_the_new_epoch() {
    let mut f = Fixture::new();
    f.controller.start(Arc::new(|_| true));
    let old_id = f.pending("old registration", 50);
    let old = f.begin(&[Some(old_id)]);
    f.controller.invalidate(&f.binding);
    f.binding.epoch += 1;
    let new_id = f.pending("new registration", 50);
    let new = f.begin(&[Some(new_id)]);
    f.controller.accepted(&new);
    f.durable().await;
    let captured = f.funding();
    assert_eq!(captured.id(), new_id);
    f.controller.accepted(&old);
    assert!(captured.check().is_err());
    assert!(matches!(
        f.controller.capture(Some(&f.binding.session)),
        Selection::Unavailable
    ));
}

#[tokio::test]
async fn default_writer_cannot_overwrite_a_spoken_grant_while_it_is_pending() {
    let f = Fixture::new();
    let id = f.pending("owner exact fifty words", 50);
    let delivery = f.begin(&[Some(id)]);
    f.controller.accepted(&delivery);
    // No worker yet: the current receipt exists, but its default is not durable.
    assert!(f.controller.review(&f.binding.session, "fifty").is_err());
    f.controller.start(Arc::new(|_| true));
    f.durable().await;
    let review = f.controller.review(&f.binding.session, "fifty").unwrap();
    let scope = f.controller.receipt(id).unwrap().scope;
    let initial = f.controller.journal.view(&scope).unwrap();
    f.controller
        .approve(&review, || {
            f.controller
                .journal
                .set_limit(&scope, initial.revision, 75, &digest(b"credential"), |_| {
                    Ok(())
                })
                .map(|_| ())
        })
        .unwrap();
    assert_eq!(f.controller.journal.view(&scope).unwrap().limit, 75);
}

#[tokio::test]
async fn changed_credential_and_disable_never_activate_a_default() {
    let f = Fixture::new();
    let authorized = Arc::new(AtomicBool::new(false));
    let current = authorized.clone();
    f.controller
        .start(Arc::new(move |_| current.load(Ordering::SeqCst)));
    let id = f.pending("old account words", 50);
    let delivery = f.begin(&[Some(id)]);
    f.controller.accepted(&delivery);
    f.durable().await;
    assert!(matches!(
        f.controller.capture(Some(&f.binding.session)),
        Selection::Unavailable
    ));
    assert_eq!(
        f.controller
            .journal
            .view(&f.controller.receipt(id).unwrap().scope)
            .unwrap()
            .limit,
        0
    );
    authorized.store(true, Ordering::SeqCst);
    f.controller.set_enabled(false);
    f.controller.set_enabled(true);
    assert!(matches!(
        f.controller.capture(Some(&f.binding.session)),
        Selection::Unavailable
    ));
    assert!(f.controller.review(&f.binding.session, "account").is_err());
}

#[tokio::test]
async fn a_refused_or_uncertain_attempt_never_restores_the_prior_epoch() {
    let f = Fixture::new();
    f.controller.start(Arc::new(|_| true));
    let id = f.pending("accepted earlier", 50);
    let delivery = f.begin(&[Some(id)]);
    f.controller.accepted(&delivery);
    f.durable().await;
    let captured = f.funding();
    let next = f.begin(&[None]);
    f.controller.refused(&next);
    assert!(captured.check().is_err());
    assert!(matches!(
        f.controller.capture(Some(&f.binding.session)),
        Selection::Unavailable
    ));
    let maybe = f.begin(&[None]);
    f.controller.uncertain(&maybe);
    assert_eq!(
        f.controller.state(&f.binding.session)["pendingDeliveries"],
        1
    );
    assert!(f.controller.review(&f.binding.session, "earlier").is_err());
}

#[test]
fn restart_retains_message_mode_and_receipts_but_no_drawable_epoch() {
    let f = Fixture::new();
    let id = f.pending("persist this exact text", 0);
    let path = f.directory.path().to_owned();
    let session = f.binding.session.clone();
    drop(f.controller);
    let restored = Controller::new(&path);
    restored.set_enabled(true);
    assert_eq!(
        restored.receipt(id).unwrap().text,
        "persist this exact text"
    );
    assert!(matches!(
        restored.capture(Some(&session)),
        Selection::Unavailable
    ));
    assert_eq!(restored.state(&session)["mode"], "message");
    assert!(restored.review(&session, "exact").is_err());
}

#[test]
fn invalid_transaction_and_capacity_leave_the_last_good_receipt_file_intact() {
    let f = Fixture::new();
    f.pending("bounded exact text", 0);
    let path = f.directory.path().join("gear-zero-input/receipts.json");
    let original = std::fs::read(&path).unwrap();
    assert!(f
        .controller
        .store
        .transact(true, |state| {
            state.receipts[0].scope.account.clear();
            Ok(())
        })
        .is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert!(f
        .controller
        .store
        .transact(true, |state| {
            state.sessions = (0..65).map(|n| format!("session-{n}")).collect();
            Ok(())
        })
        .is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    let second_runtime = Controller::new(f.directory.path());
    assert!(matches!(
        second_runtime.capture(Some(&f.binding.session)),
        Selection::Unavailable
    ));
}

#[test]
fn failed_standing_review_cannot_remove_durable_message_mode() {
    let f = Fixture::new();
    f.pending("keep message mode", 0);
    assert!(f
        .controller
        .standing(&f.binding.session, || Err(fail()))
        .is_err());
    assert_eq!(f.controller.state(&f.binding.session)["mode"], "message");
    let persisted = f
        .controller
        .store
        .transact(false, |state| Ok(state.sessions.clone()))
        .unwrap();
    assert_eq!(persisted, vec![f.binding.session]);
}

#[test]
fn resolved_ordinary_chats_do_not_consume_the_message_tracking_capacity() {
    let f = Fixture::new();
    for n in 0..100 {
        let delivery = InputDelivery {
            binding: InputBinding {
                session: format!("ordinary-{n}"),
                epoch: 0,
            },
            id: Uuid::new_v4(),
        };
        f.controller.begin(&delivery, &[None]);
        f.controller.accepted(&delivery);
    }
    assert!(matches!(
        f.controller.capture(Some("new-chat")),
        Selection::Standing(_)
    ));
    let id = f.pending("the first message-funded chat", 0);
    assert_eq!(
        f.controller.receipt(id).unwrap().text,
        "the first message-funded chat"
    );
    assert!(!f.controller.fence.lock().unwrap().unavailable);
}

#[tokio::test]
async fn delayed_old_invalidation_preserves_the_current_process_pending_steer() {
    let mut f = Fixture::new();
    f.controller.start(Arc::new(|_| true));
    let old = f.binding.clone();
    f.binding.epoch += 1;
    let pending = f.begin(&[None]);
    f.controller.invalidate(&old);
    assert_eq!(
        f.controller.state(&f.binding.session)["pendingDeliveries"],
        1
    );
    let id = f.pending("new process exact words", 50);
    let reviewed = f.begin(&[Some(id)]);
    f.controller.accepted(&reviewed);
    assert!(matches!(
        f.controller.capture(Some(&f.binding.session)),
        Selection::Unavailable
    ));
    assert!(f.controller.review(&f.binding.session, "exact").is_err());
    f.controller.refused(&pending);
}

#[tokio::test]
async fn receipt_capacity_failure_pauses_admission_without_evicting_existing_history() {
    let f = Fixture::new();
    f.controller.start(Arc::new(|_| true));
    let id = f.pending("keep all accepted history", 50);
    let delivery = f.begin(&[Some(id)]);
    f.controller.accepted(&delivery);
    f.durable().await;
    let current = f.funding();
    f.controller
        .store
        .transact(true, |state| {
            let template = state.receipts[0].clone();
            for _ in 1..512 {
                let mut copy = template.clone();
                copy.id = Uuid::new_v4();
                copy.scope.message = Some(copy.id);
                state.receipts.push(copy);
            }
            Ok(())
        })
        .unwrap();
    let mut next = f.controller.receipt(id).unwrap();
    next.id = Uuid::new_v4();
    next.scope.message = Some(next.id);
    assert!(f.controller.pending(next, &f.binding).is_err());
    assert!(current.check().is_err());
    assert!(matches!(
        f.controller.capture(Some(&f.binding.session)),
        Selection::Unavailable
    ));
    assert_eq!(
        f.controller
            .store
            .transact(false, |state| Ok(state.receipts.len()))
            .unwrap(),
        512
    );
    assert_eq!(
        f.controller.receipt(id).unwrap().text,
        "keep all accepted history"
    );
}

#[test]
fn standing_snapshot_cannot_survive_message_mode_or_a_new_standing_review() {
    let f = Fixture::new();
    let Selection::Standing(Some(old)) = f.controller.capture(Some(&f.binding.session)) else {
        panic!("standing snapshot required")
    };
    old.guard().unwrap();
    f.pending("new reviewed message", 0);
    assert!(old.guard().is_err());
    f.controller
        .standing(&f.binding.session, || Ok(()))
        .unwrap();
    assert!(old.guard().is_err());
    let Selection::Standing(Some(fresh)) = f.controller.capture(Some(&f.binding.session)) else {
        panic!("fresh standing snapshot required")
    };
    fresh.guard().unwrap();
}

#[tokio::test]
async fn revoked_pending_receipt_stays_paused_after_acceptance_until_fresh_review() {
    let f = Fixture::new();
    f.controller.start(Arc::new(|_| true));
    let id = f.pending("use fifty coins for this exact message", 50);
    let delivery = f.begin(&[Some(id)]);
    let scope = f.controller.receipt(id).unwrap().scope;
    f.controller
        .revoke(id, || f.controller.journal.revoke(&scope).map(|_| ()))
        .unwrap();
    f.controller.accepted(&delivery);
    f.durable().await;
    assert!(matches!(
        f.controller.capture(Some(&f.binding.session)),
        Selection::Unavailable
    ));
    assert_eq!(f.controller.journal.view(&scope).unwrap().limit, 0);
    let reviewed = f
        .controller
        .review(&f.binding.session, "use fifty coins")
        .unwrap();
    f.controller.approve(&reviewed, || Ok(())).unwrap();
    assert_eq!(f.funding().id(), id);
}

#[tokio::test]
async fn standing_mode_rejects_spoken_review_of_the_previous_message() {
    let f = Fixture::new();
    f.controller.start(Arc::new(|_| true));
    let id = f.pending("use fifty coins", 0);
    let delivery = f.begin(&[Some(id)]);
    f.controller.accepted(&delivery);
    f.durable().await;
    f.controller
        .standing(&f.binding.session, || Ok(()))
        .unwrap();
    assert!(f
        .controller
        .review(&f.binding.session, "use fifty coins")
        .is_err());
    assert!(f.controller.state(&f.binding.session)["acceptedReceipt"].is_null());
}

#[test]
fn leaving_resolved_message_mode_releases_session_capacity() {
    let mut f = Fixture::new();
    for n in 0..100 {
        f.binding.session = format!("message-chat-{n}");
        f.pending("reviewed words", 0);
        f.controller
            .standing(&f.binding.session, || Ok(()))
            .unwrap();
    }
    assert!(f.controller.fence.lock().unwrap().sessions.is_empty());
}

#[test]
fn refused_ordinary_inputs_do_not_exhaust_session_capacity() {
    let f = Fixture::new();
    for n in 0..100 {
        let delivery = InputDelivery {
            binding: InputBinding {
                session: format!("refused-{n}"),
                epoch: 0,
            },
            id: Uuid::new_v4(),
        };
        f.controller.begin(&delivery, &[None]);
        f.controller.refused(&delivery);
    }
    assert!(f.controller.fence.lock().unwrap().sessions.is_empty());
    assert!(!f.controller.fence.lock().unwrap().unavailable);
    f.pending("a subsequent reviewed message", 0);
}

#[tokio::test]
async fn pruned_session_incarnation_cannot_revive_a_queued_old_default() {
    let f = Fixture::new();
    let old = f.pending("old message", 50);
    let old_delivery = f.begin(&[Some(old)]);
    f.controller.accepted(&old_delivery); // Leave its durable worker queued.
    f.controller
        .standing(&f.binding.session, || Ok(()))
        .unwrap();
    let fresh = f.pending("fresh message", 20);
    let fresh_delivery = f.begin(&[Some(fresh)]);
    f.controller.accepted(&fresh_delivery);
    f.controller.start(Arc::new(|_| true));
    f.durable().await;
    assert_eq!(f.funding().id(), fresh);
    let old_scope = f.controller.receipt(old).unwrap().scope;
    assert_eq!(f.controller.journal.view(&old_scope).unwrap().limit, 0);
}
