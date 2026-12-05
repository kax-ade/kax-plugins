use super::*;

pub(super) struct Fixture {
    _dir: tempfile::TempDir,
    pub(super) root: PathBuf,
    authority: PathBuf,
    coordinator: Coordinator,
}
impl Fixture {
    pub(super) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        git_cmd(&root, &["init", "-b", "main"]);
        git_cmd(&root, &["config", "user.email", "coordinator@example.test"]);
        git_cmd(&root, &["config", "user.name", "Coordinator Test"]);
        commit(&root, "game.txt", "base\n");
        let authority = dir.path().join("authority");
        let coordinator = Coordinator::new(Store::open(&authority, Uuid::new_v4()).unwrap());
        Self {
            _dir: dir,
            root,
            authority,
            coordinator,
        }
    }
    async fn create(&self) -> Thread {
        self.coordinator
            .create(&self.root, request(Uuid::new_v4()))
            .await
            .unwrap()
    }
    async fn checkpoint(&self, t: &Thread) -> Thread {
        self.coordinator
            .checkpoint(&self.root, t.id, t.revision, true)
            .await
            .unwrap()
    }
}
pub(super) fn git_cmd(root: &Path, args: &[&str]) -> String {
    let args: Vec<String> = args
        .iter()
        .map(|arg| cadre_fs::paths::strip_verbatim(arg))
        .collect();
    let result = cadre_process::command("git")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(&args)
        .current_dir(super::strip_verbatim_path(root))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().into()
}
pub(super) fn commit(root: &Path, name: &str, content: &str) -> String {
    std::fs::write(root.join(name), content).unwrap();
    git_cmd(root, &["add", "--", name]);
    git_cmd(root, &["commit", "-m", "change"]);
    git_cmd(root, &["rev-parse", "HEAD"])
}
fn request(operation_id: Uuid) -> Create {
    Create {
        operation_id,
        title: "Improve movement".into(),
        vendor: "codex".into(),
        model: None,
        prompt: "Improve movement, then commit the work.".into(),
    }
}

#[tokio::test]
async fn build_forks_exact_integration_revision_and_fences_changed_retry_base() {
    let f = Fixture::new();
    let origin = git::head(&f.root).await.unwrap();
    let first = f.create().await;
    let integration = commit(&first.worktree, "feature.txt", "first part\n");
    let operation = Uuid::new_v4();
    let next = f
        .coordinator
        .create_from(&f.root, request(operation), Some(&integration))
        .await
        .unwrap();
    assert_eq!(next.base, integration);
    assert_eq!(git::head(&next.worktree).await.unwrap(), integration);
    assert_eq!(git::head(&f.root).await.unwrap(), origin);
    assert_eq!(
        f.coordinator
            .create_from(&f.root, request(operation), Some(&integration))
            .await
            .unwrap(),
        next
    );
    assert!(f
        .coordinator
        .create_from(&f.root, request(operation), Some(&origin))
        .await
        .is_err());
    assert!(f
        .coordinator
        .create_from(&f.root, request(Uuid::new_v4()), Some("main"))
        .await
        .is_err());
    git_cmd(&first.worktree, &["checkout", "--orphan", "unrelated"]);
    let unrelated = commit(&first.worktree, "other.txt", "unrelated\n");
    assert!(f
        .coordinator
        .create_from(&f.root, request(Uuid::new_v4()), Some(&unrelated))
        .await
        .is_err());
}

#[tokio::test]
async fn independent_threads_preserve_before_after_and_landed_work_after_delete() {
    let f = Fixture::new();
    let before = git::head(&f.root).await.unwrap();
    let t = f.create().await;
    let other = f.create().await;
    assert_ne!(t.worktree, other.worktree);
    assert_ne!(t.branch, other.branch);
    let after = commit(&t.worktree, "feature.txt", "feature\n");
    let t = f.checkpoint(&t).await;
    assert_eq!(t.turns[0].before, before);
    assert_eq!(t.turns[0].after.as_ref(), Some(&after));
    assert_eq!(t.turns[0].changed, ["feature.txt"]);
    let t = f
        .coordinator
        .preview(&f.root, t.id, t.revision)
        .await
        .unwrap();
    let t = f
        .coordinator
        .land(
            &f.root,
            t.id,
            t.revision,
            t.landing.as_ref().unwrap().id,
            true,
        )
        .await
        .unwrap();
    assert_eq!(git::head(&f.root).await.unwrap(), after);
    assert_eq!(git::branch(&f.root).await.unwrap(), "refs/heads/main");
    let t = f
        .coordinator
        .lifecycle(&f.root, t.id, t.revision, "resolve")
        .await
        .unwrap();
    let t = f
        .coordinator
        .lifecycle(&f.root, t.id, t.revision, "delete")
        .await
        .unwrap();
    assert!(t.worktree.join("feature.txt").exists());
    assert!(f.root.join("feature.txt").exists());
    assert_eq!(
        git_cmd(
            &f.root,
            &[
                "rev-parse",
                &format!("refs/cadre/threads/{}/landed", t.id.simple())
            ]
        ),
        after
    );
    let reopened = f
        .coordinator
        .lifecycle(&f.root, t.id, t.revision, "reopen")
        .await
        .unwrap();
    assert_eq!(reopened.phase, Phase::Ready);
}
#[tokio::test]
async fn retries_are_exact_and_stale_revisions_do_not_mutate() {
    let f = Fixture::new();
    let operation = Uuid::new_v4();
    let t = f
        .coordinator
        .create(&f.root, request(operation))
        .await
        .unwrap();
    assert_eq!(
        f.coordinator
            .create(&f.root, request(operation))
            .await
            .unwrap(),
        t
    );
    let mut changed = request(operation);
    changed.prompt = "Another instruction".into();
    assert!(f.coordinator.create(&f.root, changed).await.is_err());
    let noted = f
        .coordinator
        .note(
            &f.root,
            t.id,
            t.revision,
            "progress",
            "Implemented movement",
        )
        .await
        .unwrap();
    assert!(f
        .coordinator
        .note(&f.root, t.id, t.revision, "decision", "stale")
        .await
        .is_err());
    assert_eq!(noted.notes.len(), 1);
    assert!(f
        .coordinator
        .begin_turn(&f.root, t.id, noted.revision, "next".into(), Uuid::new_v4())
        .await
        .is_err());
}
#[tokio::test]
async fn prepared_dispatch_is_reserved_once_and_requires_observed_stop() {
    let f = Fixture::new();
    let t = f.create().await;
    let t = f
        .coordinator
        .reserve_dispatch(&f.root, t.id, t.revision)
        .await
        .unwrap();
    assert!(f
        .coordinator
        .reserve_dispatch(&f.root, t.id, t.revision)
        .await
        .is_err());
    let t = f
        .coordinator
        .session_started(&f.root, t.id, t.revision, "native-1".into())
        .await
        .unwrap();
    assert!(f
        .coordinator
        .checkpoint(&f.root, t.id, t.revision, false)
        .await
        .is_err());
    assert!(f
        .coordinator
        .preview(&f.root, t.id, t.revision)
        .await
        .is_err());
    assert_eq!(
        f.checkpoint(&t).await.turns[0].session_id.as_deref(),
        Some("native-1")
    );
}
#[tokio::test]
async fn dirty_work_is_reported_and_not_landed_or_discarded() {
    let f = Fixture::new();
    let t = f.create().await;
    std::fs::write(t.worktree.join("draft.txt"), "keep me").unwrap();
    let t = f.checkpoint(&t).await;
    assert!(t.turns[0]
        .changed
        .iter()
        .any(|path| path.contains("draft.txt")));
    assert!(f
        .coordinator
        .preview(&f.root, t.id, t.revision)
        .await
        .is_err());
    assert_eq!(
        std::fs::read_to_string(t.worktree.join("draft.txt")).unwrap(),
        "keep me"
    );
    let t = f
        .coordinator
        .lifecycle(&f.root, t.id, t.revision, "delete")
        .await
        .unwrap();
    assert!(t.worktree.join("draft.txt").exists());
}
#[tokio::test]
async fn landing_ticket_refuses_branch_changes_even_at_the_same_commit() {
    let f = Fixture::new();
    let t = f.create().await;
    commit(&t.worktree, "feature.txt", "feature");
    let t = f.checkpoint(&t).await;
    let t = f
        .coordinator
        .preview(&f.root, t.id, t.revision)
        .await
        .unwrap();
    git_cmd(&f.root, &["checkout", "-b", "another"]);
    assert!(f
        .coordinator
        .land(&f.root, t.id, t.revision, t.landing.unwrap().id, true)
        .await
        .is_err());
    assert!(!f.root.join("feature.txt").exists());
}
#[tokio::test]
async fn landing_ticket_refuses_advanced_destination_and_source_heads() {
    let f = Fixture::new();
    let t = f.create().await;
    commit(&t.worktree, "feature.txt", "feature");
    let t = f.checkpoint(&t).await;
    let t = f
        .coordinator
        .preview(&f.root, t.id, t.revision)
        .await
        .unwrap();
    commit(&t.worktree, "more.txt", "later");
    assert!(f
        .coordinator
        .land(
            &f.root,
            t.id,
            t.revision,
            t.landing.as_ref().unwrap().id,
            true
        )
        .await
        .is_err());
    commit(&f.root, "destination.txt", "later");
    assert!(f
        .coordinator
        .land(&f.root, t.id, t.revision, t.landing.unwrap().id, true)
        .await
        .is_err());
}
#[tokio::test]
async fn divergence_repairs_in_an_independent_worktree_and_retains_both_ancestors() {
    let f = Fixture::new();
    let t = f.create().await;
    let source = commit(&t.worktree, "game.txt", "thread\n");
    let t = f.checkpoint(&t).await;
    let destination = commit(&f.root, "game.txt", "project\n");
    assert!(f
        .coordinator
        .preview(&f.root, t.id, t.revision)
        .await
        .is_err());
    let operation = Uuid::new_v4();
    let repair = f
        .coordinator
        .repair(&f.root, t.id, t.revision, operation)
        .await
        .unwrap();
    assert_ne!(repair.worktree, t.worktree);
    assert_eq!(git::head(&f.root).await.unwrap(), destination);
    assert_eq!(
        std::fs::read_to_string(f.root.join("game.txt")).unwrap(),
        "project\n"
    );
    assert!(repair.error.as_ref().unwrap().contains("conflicts"));
    assert_eq!(
        git_cmd(&repair.worktree, &["rev-parse", "MERGE_HEAD"]),
        source
    );
    let retry = f
        .coordinator
        .repair(&f.root, t.id, t.revision, operation)
        .await
        .unwrap();
    assert_eq!(retry, repair);
    commit(&repair.worktree, "game.txt", "resolved\n");
    let repair = f.checkpoint(&repair).await;
    let repair = f
        .coordinator
        .preview(&f.root, repair.id, repair.revision)
        .await
        .unwrap();
    let repair = f
        .coordinator
        .land(
            &f.root,
            repair.id,
            repair.revision,
            repair.landing.as_ref().unwrap().id,
            true,
        )
        .await
        .unwrap();
    let after = repair.turns[0].after.as_ref().unwrap();
    git_cmd(&f.root, &["merge-base", "--is-ancestor", &source, after]);
    git_cmd(
        &f.root,
        &["merge-base", "--is-ancestor", &destination, after],
    );
}
#[tokio::test]
async fn rewritten_repair_that_discards_an_input_cannot_land() {
    let f = Fixture::new();
    let t = f.create().await;
    commit(&t.worktree, "game.txt", "thread\n");
    let t = f.checkpoint(&t).await;
    commit(&f.root, "game.txt", "project\n");
    let repair = f
        .coordinator
        .repair(&f.root, t.id, t.revision, Uuid::new_v4())
        .await
        .unwrap();
    git_cmd(&repair.worktree, &["merge", "--abort"]);
    commit(&repair.worktree, "different.txt", "discarded source");
    let repair = f.checkpoint(&repair).await;
    assert!(f
        .coordinator
        .preview(&f.root, repair.id, repair.revision)
        .await
        .is_err());
}
#[tokio::test]
async fn nested_repositories_and_gitlinks_are_refused_without_writes() {
    let f = Fixture::new();
    let nested = f.root.join("nested");
    std::fs::create_dir(&nested).unwrap();
    git_cmd(&nested, &["init"]);
    assert!(f
        .coordinator
        .create(&f.root, request(Uuid::new_v4()))
        .await
        .is_err());
    assert!(nested.join(".git").exists());
    std::fs::remove_dir_all(&nested).unwrap();
    let head = git::head(&f.root).await.unwrap();
    git_cmd(
        &f.root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},nested"),
        ],
    );
    git_cmd(&f.root, &["commit", "-m", "gitlink"]);
    assert!(f
        .coordinator
        .create(&f.root, request(Uuid::new_v4()))
        .await
        .unwrap_err()
        .contains("gitlinks"));
}
#[tokio::test]
async fn detached_or_switched_worktrees_are_refused() {
    let f = Fixture::new();
    git_cmd(&f.root, &["checkout", "--detach"]);
    assert!(f
        .coordinator
        .create(&f.root, request(Uuid::new_v4()))
        .await
        .is_err());
    git_cmd(&f.root, &["checkout", "main"]);
    let t = f.create().await;
    git_cmd(&t.worktree, &["checkout", "-b", "other-thread"]);
    assert!(f
        .coordinator
        .reserve_dispatch(&f.root, t.id, t.revision)
        .await
        .is_err());
}
#[tokio::test]
async fn runtime_ownership_survives_clones_and_dead_runtime_recovers_without_resend() {
    let f = Fixture::new();
    let t = f.create().await;
    let t = f
        .coordinator
        .reserve_dispatch(&f.root, t.id, t.revision)
        .await
        .unwrap();
    assert!(Store::open(&f.authority, Uuid::new_v4()).is_err());
    let Fixture {
        _dir,
        root,
        authority,
        coordinator,
    } = f;
    let clone = coordinator.clone();
    drop(coordinator);
    assert!(Store::open(&authority, Uuid::new_v4()).is_err());
    drop(clone);
    let coordinator = Coordinator::new(Store::open(&authority, Uuid::new_v4()).unwrap());
    let recovered = coordinator.list(&root).await.unwrap();
    assert_eq!(recovered.threads[0].phase, Phase::RecoveryRequired);
    assert_eq!(recovered.threads[0].turns[0].outcome, "dispatch-uncertain");
    assert!(coordinator
        .reserve_dispatch(&root, t.id, recovered.threads[0].revision)
        .await
        .is_err());
    drop(_dir);
}
#[tokio::test]
async fn replaced_worktree_identity_cannot_be_checkpointed() {
    let f = Fixture::new();
    let t = f.create().await;
    std::fs::rename(&t.worktree, t.worktree.with_extension("kept")).unwrap();
    std::fs::create_dir(&t.worktree).unwrap();
    assert!(f
        .coordinator
        .checkpoint(&f.root, t.id, t.revision, true)
        .await
        .is_err());
}
#[tokio::test]
async fn corruption_and_redirected_stored_worktree_fail_closed() {
    let f = Fixture::new();
    let t = f.create().await;
    let locked = f.coordinator.store.lock(&f.root).unwrap();
    drop(locked);
    let file = std::fs::read_dir(&f.authority)
        .unwrap()
        .map(|row| row.unwrap().path())
        .find(|p| p.extension().is_some_and(|s| s == "json"))
        .unwrap();
    let mut data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    data["threads"][0]["worktree"] = serde_json::json!(f.root);
    std::fs::write(&file, serde_json::to_vec(&data).unwrap()).unwrap();
    assert!(f
        .coordinator
        .checkpoint(&f.root, t.id, t.revision, true)
        .await
        .is_err());
    std::fs::write(&file, b"bad state").unwrap();
    assert!(f.coordinator.list(&f.root).await.is_err());
    assert_eq!(std::fs::read(&file).unwrap(), b"bad state");
}
#[cfg(unix)]
#[test]
fn authority_symlinks_and_nonprivate_files_are_refused() {
    use std::os::unix::fs::{symlink, PermissionsExt as _};
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir(&real).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
    let linked = dir.path().join("linked");
    symlink(&real, &linked).unwrap();
    assert!(Store::open(&linked, Uuid::new_v4()).is_err());
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Store::open(&real, Uuid::new_v4()).is_err());
}

#[tokio::test]
async fn worktree_git_pointer_redirection_cannot_dispatch() {
    let f = Fixture::new();
    let t = f.create().await;
    let other = f._dir.path().join("unrelated");
    std::fs::create_dir(&other).unwrap();
    git_cmd(&other, &["init", "-b", &t.branch]);
    std::fs::write(
        t.worktree.join(".git"),
        format!("gitdir: {}\n", other.join(".git").display()),
    )
    .unwrap();
    assert!(f
        .coordinator
        .reserve_dispatch(&f.root, t.id, t.revision)
        .await
        .unwrap_err()
        .contains("repository changed"));
}
#[tokio::test]
async fn a_repair_cannot_launder_its_missing_source_through_another_repair() {
    let f = Fixture::new();
    let t = f.create().await;
    commit(&t.worktree, "game.txt", "source\n");
    let t = f.checkpoint(&t).await;
    commit(&f.root, "game.txt", "destination\n");
    let repair = f
        .coordinator
        .repair(&f.root, t.id, t.revision, Uuid::new_v4())
        .await
        .unwrap();
    git_cmd(&repair.worktree, &["merge", "--abort"]);
    commit(&repair.worktree, "other.txt", "discard source");
    let repair = f.checkpoint(&repair).await;
    assert!(f
        .coordinator
        .repair(&f.root, repair.id, repair.revision, Uuid::new_v4())
        .await
        .is_err());
}
#[tokio::test]
async fn maximum_multibyte_titles_can_be_repaired() {
    let f = Fixture::new();
    let mut request = request(Uuid::new_v4());
    request.title = "🎮".repeat(50);
    let t = f.coordinator.create(&f.root, request).await.unwrap();
    commit(&t.worktree, "source.txt", "source");
    let t = f.checkpoint(&t).await;
    commit(&f.root, "destination.txt", "destination");
    let repair = f
        .coordinator
        .repair(&f.root, t.id, t.revision, Uuid::new_v4())
        .await
        .unwrap();
    assert!(repair.title.len() <= 200);
}
#[tokio::test]
async fn dispatch_rechecks_ignored_nested_repositories() {
    let f = Fixture::new();
    commit(&f.root, ".gitignore", "ignored/\n");
    let t = f.create().await;
    let ignored = t.worktree.join("ignored");
    std::fs::create_dir(&ignored).unwrap();
    git_cmd(&ignored, &["init"]);
    assert!(git::clean(&t.worktree).await.is_ok());
    assert!(f
        .coordinator
        .reserve_dispatch(&f.root, t.id, t.revision)
        .await
        .is_err());
}
#[tokio::test]
async fn interrupted_worktree_admission_can_be_adopted_without_creation_replay() {
    let f = Fixture::new();
    let t = f.create().await;
    let mut locked = f.coordinator.store.lock(&f.root).unwrap();
    let interrupted = locked.project.as_mut().unwrap().thread_mut(t.id).unwrap();
    interrupted.phase = Phase::Preparing;
    interrupted.worktree_identity = None;
    interrupted.git_dir = None;
    locked.save().unwrap();
    drop(locked);
    let Fixture {
        _dir,
        root,
        authority,
        coordinator,
    } = f;
    drop(coordinator);
    let coordinator = Coordinator::new(Store::open(&authority, Uuid::new_v4()).unwrap());
    let project = coordinator.list(&root).await.unwrap();
    let adopted = coordinator
        .adopt_worktree(&root, t.id, project.threads[0].revision)
        .await
        .unwrap();
    assert_eq!(adopted.phase, Phase::Ready);
    assert_eq!(adopted.worktree_identity, t.worktree_identity);
    assert_eq!(adopted.turns[0].outcome, "prepared");
    drop(_dir);
}
#[tokio::test]
async fn failed_preservation_leaves_a_durable_checkpoint_uncertainty_marker() {
    let f = Fixture::new();
    let t = f.create().await;
    let lock = f.root.join(format!(
        ".git/refs/cadre/threads/{}/turn/1/after.lock",
        t.id.simple()
    ));
    std::fs::write(&lock, "held").unwrap();
    assert!(f
        .coordinator
        .checkpoint(&f.root, t.id, t.revision, true)
        .await
        .is_err());
    let project = f.coordinator.list(&f.root).await.unwrap();
    assert_eq!(project.threads[0].phase, Phase::Checkpointing);
    assert!(project.threads[0].turns[0].after.is_none());
    std::fs::remove_file(lock).unwrap();
}

#[tokio::test]
async fn repair_worker_admits_retained_conflicts_once() {
    let f = Fixture::new();
    let t = f.create().await;
    commit(&t.worktree, "game.txt", "worker\n");
    let t = f.checkpoint(&t).await;
    commit(&f.root, "game.txt", "owner\n");
    let repair = f
        .coordinator
        .repair(&f.root, t.id, t.revision, Uuid::new_v4())
        .await
        .unwrap();
    assert!(repair.error.is_some());
    let dispatched = f
        .coordinator
        .reserve_dispatch(&f.root, repair.id, repair.revision)
        .await
        .unwrap();
    assert_eq!(dispatched.phase, Phase::Dispatching);
    assert!(f
        .coordinator
        .reserve_dispatch(&f.root, dispatched.id, dispatched.revision)
        .await
        .is_err());
    assert_eq!(
        git_cmd(&repair.worktree, &["rev-parse", "MERGE_HEAD"]),
        t.turns[0].after.as_ref().unwrap().as_str()
    );
}

#[tokio::test]
async fn unchanged_tree_pending_merge_is_not_a_clean_destination() {
    let f = Fixture::new();
    git_cmd(&f.root, &["branch", "same-tree"]);
    git_cmd(&f.root, &["switch", "same-tree"]);
    git_cmd(&f.root, &["commit", "--allow-empty", "-m", "same tree"]);
    git_cmd(&f.root, &["switch", "main"]);
    git_cmd(&f.root, &["merge", "--no-ff", "--no-commit", "same-tree"]);
    assert!(git_cmd(&f.root, &["status", "--porcelain"]).is_empty());
    assert!(git::clean(&f.root)
        .await
        .unwrap_err()
        .contains("outstanding Git operation"));
}

#[tokio::test]
async fn failed_landing_aborts_prepared_ref_locks_and_retains_external_index_lock() {
    let f = Fixture::new();
    let before = git::head(&f.root).await.unwrap();
    let t = f.create().await;
    let after = commit(&t.worktree, "feature.txt", "feature\n");
    let index = git_cmd(
        &f.root,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    );
    let external_lock = PathBuf::from(format!("{index}.lock"));
    std::fs::write(&external_lock, "external lock").unwrap();
    assert!(
        git::fast_forward(&f.root, &before, &after, "refs/heads/main")
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(&external_lock).unwrap(),
        "external lock"
    );
    assert_eq!(git::head(&f.root).await.unwrap(), before);
    let git_dir = git_cmd(&f.root, &["rev-parse", "--absolute-git-dir"]);
    assert!(!Path::new(&git_dir).join("HEAD.lock").exists());
    assert!(!Path::new(&git_dir).join("refs/heads/main.lock").exists());
}

#[tokio::test]
async fn repair_dispatch_refuses_an_unrelated_merge_with_unchanged_head() {
    let f = Fixture::new();
    let t = f.create().await;
    commit(&t.worktree, "game.txt", "worker\n");
    let t = f.checkpoint(&t).await;
    commit(&f.root, "game.txt", "owner\n");
    let repair = f
        .coordinator
        .repair(&f.root, t.id, t.revision, Uuid::new_v4())
        .await
        .unwrap();
    git_cmd(&repair.worktree, &["merge", "--abort"]);
    let metadata = git_cmd(
        &repair.worktree,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "CHERRY_PICK_HEAD",
        ],
    );
    std::fs::write(
        metadata,
        format!("{}\n", t.turns[0].after.as_ref().unwrap()),
    )
    .unwrap();
    assert!(f
        .coordinator
        .reserve_dispatch(&f.root, repair.id, repair.revision)
        .await
        .is_err());
}
