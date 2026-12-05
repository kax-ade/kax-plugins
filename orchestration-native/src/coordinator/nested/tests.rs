use super::*;
use crate::coordinator::{
    tests::{commit, git_cmd, Fixture},
    Coordinator, Create, Store, Thread,
};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

fn faults() -> &'static Mutex<HashMap<PathBuf, String>> {
    static FAULTS: OnceLock<Mutex<HashMap<PathBuf, String>>> = OnceLock::new();
    FAULTS.get_or_init(Mutex::default)
}
pub(super) fn fault(root: &Path, boundary: &str) -> Result<()> {
    let mut faults = faults().lock().unwrap();
    if faults.get(root).is_some_and(|b| b == boundary) {
        faults.remove(root);
        return Err(format!("Injected interruption after {boundary}"));
    }
    Ok(())
}
fn child(root: &Path, path: &str, gitlink: bool) -> String {
    let path = root.join(path);
    std::fs::create_dir_all(&path).unwrap();
    git_cmd(&path, &["init", "-b", "nested-main"]);
    git_cmd(&path, &["config", "user.email", "nested@example.test"]);
    git_cmd(&path, &["config", "user.name", "Nested Test"]);
    let head = commit(&path, "index.html", "original nested bytes\n");
    if gitlink {
        git_cmd(
            root,
            &["add", "--", path.file_name().unwrap().to_str().unwrap()],
        );
        git_cmd(root, &["commit", "-m", "retain nested gitlink"]);
    }
    head
}
struct Prepared {
    _fixture: Fixture,
    root: PathBuf,
    authority: Authority,
    engine: Coordinator,
    snapshot: Snapshot,
    thread: Thread,
    original: String,
    nested_head: String,
}
async fn prepared(gitlink: bool) -> Prepared {
    prepared_branch(gitlink, None).await
}
async fn prepared_branch(gitlink: bool, branch: Option<&str>) -> Prepared {
    let fixture = Fixture::new();
    let root = fixture.root.canonicalize().unwrap();
    let nested_head = child(&root, "game", gitlink);
    if let Some(branch) = branch {
        git_cmd(&root.join("game"), &["branch", "-m", branch]);
        git_cmd(&root.join("game"), &["pack-refs", "--all", "--prune"]);
        let loose = root.join("game/.git/refs/heads/topic");
        if loose.exists() {
            std::fs::remove_dir_all(loose).unwrap();
        }
    }
    let state = root.parent().unwrap().join("native-project-coordinator");
    let engine = Coordinator::new(Store::open(&state, Uuid::new_v4()).unwrap());
    let authority = engine.nested();
    let original = git::head(&root).await.unwrap();
    let snapshot = authority.review(&root, "owner", &|| Ok(())).await.unwrap();
    assert_eq!(snapshot.phase, Phase::Reviewed);
    assert!(
        engine.create(&root, request()).await.is_err(),
        "review is not consent"
    );
    authority
        .accept(&root, "owner", snapshot.id, &|| Ok(()))
        .await
        .unwrap();
    let thread = engine.create(&root, request()).await.unwrap();
    assert_eq!(thread.base, snapshot.commit.as_ref().unwrap().as_str());
    assert_eq!(
        std::fs::read_to_string(thread.worktree.join("game/index.html")).unwrap(),
        "original nested bytes\n"
    );
    assert!(!thread.worktree.join("game/.git").exists());
    assert_eq!(git::head(&root).await.unwrap(), original);
    assert_eq!(git::head(&root.join("game")).await.unwrap(), nested_head);
    assert!(root.join("game/.git").exists());
    commit(
        &thread.worktree,
        "game/index.html",
        "worker edited nested files\n",
    );
    let thread = engine
        .checkpoint(&root, thread.id, thread.revision, true)
        .await
        .unwrap();
    let thread = engine
        .preview(&root, thread.id, thread.revision)
        .await
        .unwrap();
    Prepared {
        _fixture: fixture,
        root,
        authority,
        engine,
        snapshot,
        thread,
        original,
        nested_head,
    }
}
fn request() -> Create {
    Create {
        operation_id: Uuid::new_v4(),
        title: "Nested work".into(),
        vendor: "codex".into(),
        model: None,
        prompt: "Edit the nested game".into(),
    }
}
async fn land(p: &Prepared) -> Result<Thread> {
    p.engine
        .land(
            &p.root,
            p.thread.id,
            p.thread.revision,
            p.thread.landing.as_ref().unwrap().id,
            true,
        )
        .await
}

#[tokio::test]
async fn standalone_and_gitlink_forks_keep_original_intact_until_explicit_landing() {
    for gitlink in [false, true] {
        let p = prepared(gitlink).await;
        assert_eq!(
            std::fs::read_to_string(p.root.join("game/index.html")).unwrap(),
            "original nested bytes\n"
        );
        let landed = land(&p).await.unwrap();
        assert_eq!(
            git::head(&p.root).await.unwrap(),
            landed.landing.unwrap().source
        );
        assert!(!p.root.join("game/.git").exists());
        assert!(p.root.join("game/.git.cadre-backup").exists());
        assert_eq!(
            git_cmd(
                &p.root,
                &[
                    "--git-dir",
                    p.root.join("game/.git.cadre-backup").to_str().unwrap(),
                    "rev-parse",
                    "HEAD"
                ]
            ),
            p.nested_head
        );
        assert_eq!(
            p.authority.inspect(&p.root).await.unwrap().classification,
            "candidate-installed"
        );
        assert!(!p.authority.pending(&p.root).unwrap());
        assert_eq!(
            std::fs::read_to_string(p.root.join("game/index.html")).unwrap(),
            "worker edited nested files\n"
        );
        git::clean(&p.root).await.unwrap();
    }
}

#[tokio::test]
async fn every_landing_effect_boundary_holds_custody_without_replay() {
    for boundary in [
        "landing-intent",
        "exclude-written",
        "backup:game",
        "backups-moved",
        "index-read",
        "index-converted",
        "files-written",
        "files-installed",
        "refs-published",
        "applied",
    ] {
        let p = prepared(true).await;
        faults()
            .lock()
            .unwrap()
            .insert(p.root.clone(), boundary.into());
        assert!(
            land(&p)
                .await
                .unwrap_err()
                .contains("Injected interruption"),
            "{boundary}"
        );
        let inspected = p.authority.inspect(&p.root).await.unwrap();
        let snapshot = inspected.snapshot.as_ref().unwrap();
        let intent = snapshot.intent.as_ref().unwrap();
        assert_eq!(
            hex(&Sha256::digest(
                std::fs::read(&intent.original_index).unwrap()
            )),
            intent.original_index_sha256
        );
        if boundary == "applied" {
            assert_eq!(snapshot.phase, Phase::Applied);
            assert_eq!(inspected.classification, "candidate-installed");
            continue;
        }
        assert!(snapshot.phase.uncertain(), "{boundary}");
        assert!(p.engine.create(&p.root, request()).await.is_err());
        assert!(p
            .authority
            .review(&p.root, "owner", &|| Ok(()))
            .await
            .is_err());
        assert!(p
            .authority
            .begin_landing(&p.root, &intent.source, &p.thread.worktree, true)
            .await
            .is_err());
        assert!(p
            .authority
            .reconcile(
                &p.root,
                "other-owner",
                p.snapshot.id,
                "landing-complete",
                &|| Ok(())
            )
            .await
            .is_err());
        match inspected.classification.as_str() {
            "original-intact" => {
                assert_eq!(git::head(&p.root).await.unwrap(), p.original);
                p.authority
                    .reconcile(
                        &p.root,
                        "owner",
                        p.snapshot.id,
                        "original-restored",
                        &|| Ok(()),
                    )
                    .await
                    .unwrap();
            }
            "candidate-installed" => {
                p.authority
                    .reconcile(&p.root, "owner", p.snapshot.id, "landing-complete", &|| {
                        Ok(())
                    })
                    .await
                    .unwrap();
            }
            "manual-recovery-required" => {
                assert!(p
                    .authority
                    .reconcile(&p.root, "owner", p.snapshot.id, "landing-complete", &|| Ok(
                        ()
                    ))
                    .await
                    .is_err());
                // Owner recovery is deliberately outside the product API. Restore the exact
                // saved index, metadata and original bytes, then native verification settles it.
                std::fs::rename(
                    p.root.join("game/.git.cadre-backup"),
                    p.root.join("game/.git"),
                )
                .unwrap();
                std::fs::write(p.root.join("game/index.html"), "original nested bytes\n").unwrap();
                std::fs::copy(&intent.original_index, p.root.join(".git/index")).unwrap();
                assert_eq!(git::head(&p.root).await.unwrap(), p.original);
                p.authority
                    .reconcile(
                        &p.root,
                        "owner",
                        p.snapshot.id,
                        "original-restored",
                        &|| Ok(()),
                    )
                    .await
                    .unwrap();
            }
            other => panic!("unexpected {boundary}: {other}"),
        }
    }
}

#[tokio::test]
async fn staged_dirty_changed_identity_and_ignored_collision_refuse_without_original_mutation() {
    let p = prepared(true).await;
    std::fs::write(p.root.join("game/index.html"), "owner edits\n").unwrap();
    assert!(land(&p).await.is_err());
    assert!(p.root.join("game/.git").exists());
    std::fs::write(p.root.join("game/index.html"), "original nested bytes\n").unwrap();
    git_cmd(
        &p.root,
        &[
            "update-index",
            "--cacheinfo",
            &format!("160000,{},game", p.original),
        ],
    );
    assert!(land(&p).await.is_err());
    assert!(p.root.join("game/.git").exists());
    git_cmd(&p.root, &["read-tree", &p.original]);
    git_cmd(&p.root, &["config", "core.excludesFile", "/dev/null"]);
    std::fs::write(p.root.join(".git/info/exclude"), "owner-private.txt\n").unwrap();
    std::fs::write(p.root.join("owner-private.txt"), "untracked owner bytes").unwrap();
    std::fs::write(
        p.thread.worktree.join("owner-private.txt"),
        "candidate bytes\n",
    )
    .unwrap();
    git_cmd(&p.thread.worktree, &["add", "-f", "owner-private.txt"]);
    git_cmd(
        &p.thread.worktree,
        &["commit", "-m", "candidate path collision"],
    );
    let after = git::head(&p.thread.worktree).await.unwrap();
    assert!(p
        .authority
        .begin_landing(&p.root, &after, &p.thread.worktree, true)
        .await
        .is_err());
    assert_eq!(
        std::fs::read_to_string(p.root.join("owner-private.txt")).unwrap(),
        "untracked owner bytes"
    );
    assert!(p.root.join("game/.git").exists());
}

#[tokio::test]
async fn shared_g10_g14_authority_fences_concurrent_operations_and_owner_changes() {
    let p = prepared(true).await;
    let g14 = Coordinator::new(
        Store::open(
            &p.root.parent().unwrap().join("build-worktrees"),
            Uuid::new_v4(),
        )
        .unwrap(),
    );
    assert!(g14.nested().pending(&p.root).unwrap());
    assert!(g14.nested().owner(&p.root, "other-owner").is_err());
    let source = p.thread.landing.as_ref().unwrap().source.clone();
    let held = p
        .authority
        .begin_landing(&p.root, &source, &p.thread.worktree, true)
        .await
        .unwrap()
        .unwrap();
    assert!(g14
        .nested()
        .inspect(&p.root)
        .await
        .unwrap_err()
        .contains("Another G10/G14"));
    assert!(g14.create(&p.root, request()).await.is_err());
    drop(held);
    assert!(g14.nested().original(&p.root).await.is_err());
    assert_eq!(git::head(&p.root).await.unwrap(), p.original);
    assert!(p.root.join("game/.git").exists());
}

#[tokio::test]
async fn recursive_initialized_submodule_metadata_is_retained_at_remapped_administration() {
    let f = Fixture::new();
    let root = f.root.canonicalize().unwrap();
    child(&root, "game", false);
    let inner = root.parent().unwrap().join("inner-source");
    std::fs::create_dir(&inner).unwrap();
    git_cmd(&inner, &["init", "-b", "inner-main"]);
    git_cmd(&inner, &["config", "user.email", "nested@example.test"]);
    git_cmd(&inner, &["config", "user.name", "Nested Test"]);
    let inner_head = commit(&inner, "inner.txt", "deep committed bytes\n");
    git_cmd(
        &root.join("game"),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            inner.to_str().unwrap(),
            "vendor/inner",
        ],
    );
    git_cmd(
        &root.join("game"),
        &["commit", "-am", "add deeper submodule"],
    );
    git_cmd(&root, &["add", "game"]);
    git_cmd(&root, &["commit", "-m", "add nested repository"]);
    let engine = Coordinator::new(
        Store::open(
            &root.parent().unwrap().join("coordinator-deep"),
            Uuid::new_v4(),
        )
        .unwrap(),
    );
    let authority = engine.nested();
    let snapshot = authority.review(&root, "owner", &|| Ok(())).await.unwrap();
    assert_eq!(
        snapshot
            .repositories
            .iter()
            .map(|r| r.path.as_str())
            .collect::<Vec<_>>(),
        ["game", "game/vendor/inner"]
    );
    authority
        .accept(&root, "owner", snapshot.id, &|| Ok(()))
        .await
        .unwrap();
    let t = engine.create(&root, request()).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(t.worktree.join("game/vendor/inner/inner.txt")).unwrap(),
        "deep committed bytes\n"
    );
    assert!(root.join("game/.git").exists());
    assert!(root.join("game/vendor/inner/.git").is_file());
    let t = engine
        .checkpoint(&root, t.id, t.revision, true)
        .await
        .unwrap();
    let t = engine.preview(&root, t.id, t.revision).await.unwrap();
    engine
        .land(
            &root,
            t.id,
            t.revision,
            t.landing.as_ref().unwrap().id,
            true,
        )
        .await
        .unwrap();
    let inspected = authority.inspect(&root).await.unwrap();
    assert_eq!(
        inspected.classification, "candidate-installed",
        "{}",
        inspected.detail
    );
    let retained = inspected
        .backups
        .iter()
        .find(|(path, _, _)| path == "game/vendor/inner")
        .unwrap();
    assert_eq!(
        git_cmd(
            &root,
            &[
                "--git-dir",
                retained.2.to_str().unwrap(),
                "rev-parse",
                "HEAD"
            ]
        ),
        inner_head
    );
    assert!(root.join("game/vendor/inner/.git.cadre-backup").is_file());
}

#[tokio::test]
async fn revoked_late_owner_admission_never_converts_original_metadata() {
    let p = prepared(true).await;
    let error = p
        .engine
        .land_admitted(
            &p.root,
            p.thread.id,
            p.thread.revision,
            p.thread.landing.as_ref().unwrap().id,
            true,
            Some(std::sync::Arc::new(|| {
                Err("owner or connection revoked".into())
            })),
            true,
        )
        .await
        .unwrap_err();
    assert!(error.contains("revoked"));
    assert!(p.root.join("game/.git").exists());
    assert!(!p.root.join("game/.git.cadre-backup").exists());
    assert_eq!(git::head(&p.root).await.unwrap(), p.original);
    assert_eq!(
        p.authority.inspect(&p.root).await.unwrap().classification,
        "original-intact"
    );
}

#[tokio::test]
async fn automatic_conversion_admission_refuses_under_the_shared_lock() {
    let p = prepared(true).await;
    let source = &p.thread.landing.as_ref().unwrap().source;
    let error = p
        .authority
        .begin_landing(&p.root, source, &p.thread.worktree, false)
        .await
        .err()
        .unwrap();
    assert!(error.contains("explicit owner-confirmed"));
    let snapshot = p
        .authority
        .inspect(&p.root)
        .await
        .unwrap()
        .snapshot
        .unwrap();
    assert_eq!(snapshot.phase, Phase::Accepted);
    assert!(snapshot.intent.is_none());
    assert!(p.root.join("game/.git").exists());
}

#[tokio::test]
async fn stale_review_and_unrepresented_repository_cannot_grant_consent() {
    let f = Fixture::new();
    let root = f.root.canonicalize().unwrap();
    child(&root, "game", true);
    let engine = Coordinator::new(
        Store::open(
            &root.parent().unwrap().join("coordinator-stale"),
            Uuid::new_v4(),
        )
        .unwrap(),
    );
    let authority = engine.nested();
    let snapshot = authority.review(&root, "owner", &|| Ok(())).await.unwrap();
    git_cmd(&root.join("game"), &["branch", "other-name"]);
    git_cmd(&root.join("game"), &["checkout", "other-name"]);
    assert!(authority
        .accept(&root, "owner", snapshot.id, &|| Ok(()))
        .await
        .is_err());
    git_cmd(&root.join("game"), &["checkout", "nested-main"]);
    let original_metadata = root.join("game/.git-original-test");
    std::fs::rename(root.join("game/.git"), &original_metadata).unwrap();
    git_cmd(&root.join("game"), &["init", "-b", "replacement"]);
    assert!(authority
        .accept(&root, "owner", snapshot.id, &|| Ok(()))
        .await
        .is_err());
    std::fs::remove_dir_all(root.join("game/.git")).unwrap();
    std::fs::rename(&original_metadata, root.join("game/.git")).unwrap();
    child(&root, "docs", false);
    std::fs::write(root.join(".git/info/exclude"), "docs/\n").unwrap();
    assert!(authority
        .review(&root, "owner", &|| Ok(()))
        .await
        .unwrap_err()
        .contains("outside the supported"));
    assert!(root.join("game/.git").exists());
    assert!(root.join("docs/.git").exists());
}

#[tokio::test]
async fn frozen_review_edits_and_child_only_ignored_data_are_refused_before_conversion() {
    let f = Fixture::new();
    let root = f.root.canonicalize().unwrap();
    child(&root, "game", true);
    let engine = Coordinator::new(
        Store::open(
            &root.parent().unwrap().join("coordinator-ignore"),
            Uuid::new_v4(),
        )
        .unwrap(),
    );
    let authority = engine.nested();
    std::fs::write(root.join("game/.git/info/exclude"), "scratch.txt\n").unwrap();
    std::fs::write(root.join("game/scratch.txt"), "owner ignored data\n").unwrap();
    assert!(authority
        .review(&root, "owner", &|| Ok(()))
        .await
        .unwrap_err()
        .contains("would become untracked"));
    assert!(root.join("game/.git").exists());
    commit(&root.join("game"), ".gitignore", "scratch.txt\n");
    git_cmd(&root, &["add", "game"]);
    git_cmd(&root, &["commit", "-m", "parent-compatible nested ignores"]);
    let snapshot = authority.review(&root, "owner", &|| Ok(())).await.unwrap();
    std::fs::write(
        snapshot.worktree.join("game/index.html"),
        "review copy edited\n",
    )
    .unwrap();
    assert!(authority
        .accept(&root, "owner", snapshot.id, &|| Ok(()))
        .await
        .is_err());
    assert!(root.join("game/.git").exists());
    std::fs::write(
        snapshot.worktree.join("game/index.html"),
        "original nested bytes\n",
    )
    .unwrap();
    authority
        .accept(&root, "owner", snapshot.id, &|| Ok(()))
        .await
        .unwrap();
    let t = engine.create(&root, request()).await.unwrap();
    let t = engine
        .checkpoint(&root, t.id, t.revision, true)
        .await
        .unwrap();
    let t = engine.preview(&root, t.id, t.revision).await.unwrap();
    engine
        .land(
            &root,
            t.id,
            t.revision,
            t.landing.as_ref().unwrap().id,
            true,
        )
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("game/scratch.txt")).unwrap(),
        "owner ignored data\n"
    );
    git::clean(&root).await.unwrap();
}

#[test]
fn project_lock_is_explicitly_released_even_when_a_fork_retains_the_open_description() {
    let f = Fixture::new();
    let authority = Authority::new(f.root.parent().unwrap().join("lock-authority"));
    let locked = authority.lock(&f.root).unwrap();
    // A concurrent fork can inherit this description until exec even with CLOEXEC set.
    let inherited = locked._lock.try_clone().unwrap();
    drop(locked);
    let reacquired = authority.lock(&f.root).unwrap();
    drop(reacquired);
    drop(inherited);
}

#[tokio::test]
async fn read_inspection_and_scheduler_admission_share_custody_without_false_uncertainty() {
    let p = prepared(true).await;
    let inspection_read = p.authority.read(&p.root).unwrap();
    assert!(p.authority.pending(&p.root).unwrap());
    p.authority.owner(&p.root, "owner").unwrap();
    p.authority.original(&p.root).await.unwrap();
    assert!(p.authority.lock(&p.root).is_err());
    drop(inspection_read);
    p.authority.lock(&p.root).unwrap();
}

struct IndexBarrierState {
    reached: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
fn index_barriers() -> &'static Mutex<HashMap<PathBuf, std::sync::Arc<IndexBarrierState>>> {
    static BARRIERS: OnceLock<Mutex<HashMap<PathBuf, std::sync::Arc<IndexBarrierState>>>> =
        OnceLock::new();
    BARRIERS.get_or_init(Mutex::default)
}
pub(super) async fn before_index_lock(root: &Path) {
    let barrier = index_barriers().lock().unwrap().get(root).cloned();
    if let Some(barrier) = barrier {
        barrier.reached.notify_one();
        barrier.release.notified().await;
    }
}

#[tokio::test]
async fn concurrent_parent_staging_wins_the_real_index_lock_and_survives_conversion_refusal() {
    let p = prepared(true).await;
    let mut landing = p
        .authority
        .begin_landing(
            &p.root,
            &p.thread.landing.as_ref().unwrap().source,
            &p.thread.worktree,
            true,
        )
        .await
        .unwrap()
        .unwrap();
    let barrier = std::sync::Arc::new(IndexBarrierState {
        reached: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    index_barriers()
        .lock()
        .unwrap()
        .insert(p.root.clone(), barrier.clone());
    let root = p.root.clone();
    let task = tokio::spawn(async move { landing.install_conversion(&root, None).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        barrier.reached.notified(),
    )
    .await
    .unwrap();
    std::fs::write(
        p.root.join("game.txt"),
        "owner staged while conversion prepared\n",
    )
    .unwrap();
    git_cmd(&p.root, &["add", "game.txt"]);
    let staged = std::fs::read(p.root.join(".git/index")).unwrap();
    barrier.release.notify_one();
    let error = task.await.unwrap().unwrap_err();
    index_barriers().lock().unwrap().remove(&p.root);
    assert!(
        error.contains("staged changes") || error.contains("index does not exactly match"),
        "{error}"
    );
    assert_eq!(std::fs::read(p.root.join(".git/index")).unwrap(), staged);
    assert_eq!(
        git_cmd(&p.root, &["show", ":game.txt"]),
        "owner staged while conversion prepared"
    );
    assert!(p.root.join("game/.git").exists());
    assert!(!p.root.join("game/.git.cadre-backup").exists());
    assert!(!p.root.join(".git/index.lock").exists());
    assert_eq!(git::head(&p.root).await.unwrap(), p.original);
}

#[tokio::test]
async fn existing_index_lock_and_late_backup_collision_are_preserved_without_overwrite() {
    for backup_collision in [false, true] {
        let p = prepared(true).await;
        let original_index = std::fs::read(p.root.join(".git/index")).unwrap();
        let mut landing = p
            .authority
            .begin_landing(
                &p.root,
                &p.thread.landing.as_ref().unwrap().source,
                &p.thread.worktree,
                true,
            )
            .await
            .unwrap()
            .unwrap();
        let sentinel = if backup_collision {
            p.root.join("game/.git.cadre-backup")
        } else {
            p.root.join(".git/index.lock")
        };
        if !backup_collision {
            std::fs::write(&sentinel, "other writer lock").unwrap();
        }
        let admission = || {
            if backup_collision && p.root.join(".git/index.lock").exists() && !sentinel.exists() {
                std::fs::write(&sentinel, "owner backup collision").unwrap();
            }
            Ok(())
        };
        assert!(landing
            .install_conversion(&p.root, Some(&admission))
            .await
            .is_err());
        drop(landing);
        assert_eq!(
            std::fs::read_to_string(&sentinel).unwrap(),
            if backup_collision {
                "owner backup collision"
            } else {
                "other writer lock"
            }
        );
        assert_eq!(
            std::fs::read(p.root.join(".git/index")).unwrap(),
            original_index
        );
        assert!(p.root.join("game/.git").exists());
        assert_eq!(git::head(&p.root).await.unwrap(), p.original);
    }
}

#[tokio::test]
async fn nested_git_writer_locks_are_preserved_and_refuse_before_any_original_effect() {
    for relative in [
        "index.lock",
        "HEAD.lock",
        "refs/heads/nested-main.lock",
        "packed-refs.lock",
    ] {
        let p = prepared(true).await;
        let index = std::fs::read(p.root.join(".git/index")).unwrap();
        let nested_index = std::fs::read(p.root.join("game/.git/index")).unwrap();
        let exclude = std::fs::read(p.root.join(".git/info/exclude")).unwrap();
        let mut landing = p
            .authority
            .begin_landing(
                &p.root,
                &p.thread.landing.as_ref().unwrap().source,
                &p.thread.worktree,
                true,
            )
            .await
            .unwrap()
            .unwrap();
        let sentinel = p.root.join("game/.git").join(relative);
        std::fs::write(&sentinel, "other child writer lock").unwrap();
        let error = landing.install_conversion(&p.root, None).await.unwrap_err();
        assert!(
            error.contains("Nested Git writer lock"),
            "{relative}: {error}"
        );
        drop(landing);
        assert_eq!(
            std::fs::read_to_string(&sentinel).unwrap(),
            "other child writer lock"
        );
        assert_eq!(std::fs::read(p.root.join(".git/index")).unwrap(), index);
        assert_eq!(
            std::fs::read(p.root.join("game/.git/index")).unwrap(),
            nested_index
        );
        assert_eq!(
            std::fs::read(p.root.join(".git/info/exclude")).unwrap(),
            exclude
        );
        assert!(!p.root.join("game/.git.cadre-backup").exists());
        assert!(!p.root.join(".git/index.lock").exists());
        assert_eq!(
            p.authority.inspect(&p.root).await.unwrap().classification,
            "manual-recovery-required"
        );
        std::fs::remove_file(sentinel).unwrap();
        assert_eq!(
            p.authority.inspect(&p.root).await.unwrap().classification,
            "original-intact"
        );
    }
}

#[tokio::test]
async fn child_commit_before_writer_custody_is_retained_and_refuses_conversion() {
    let p = prepared(true).await;
    let mut landing = p
        .authority
        .begin_landing(
            &p.root,
            &p.thread.landing.as_ref().unwrap().source,
            &p.thread.worktree,
            true,
        )
        .await
        .unwrap()
        .unwrap();
    let index = std::fs::read(p.root.join(".git/index")).unwrap();
    let barrier = std::sync::Arc::new(IndexBarrierState {
        reached: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    index_barriers()
        .lock()
        .unwrap()
        .insert(p.root.clone(), barrier.clone());
    let root = p.root.clone();
    let task = tokio::spawn(async move { landing.install_conversion(&root, None).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        barrier.reached.notified(),
    )
    .await
    .unwrap();
    let head = commit(
        &p.root.join("game"),
        "index.html",
        "new owner child commit\n",
    );
    let child_index = std::fs::read(p.root.join("game/.git/index")).unwrap();
    barrier.release.notify_one();
    assert!(task.await.unwrap().is_err());
    index_barriers().lock().unwrap().remove(&p.root);
    assert_eq!(git::head(&p.root.join("game")).await.unwrap(), head);
    assert_eq!(
        std::fs::read(p.root.join("game/.git/index")).unwrap(),
        child_index
    );
    assert_eq!(std::fs::read(p.root.join(".git/index")).unwrap(), index);
    assert!(!p.root.join("game/.git.cadre-backup").exists());
    for path in nested_lock_paths(&p.snapshot, false) {
        assert!(!path.exists(), "{}", path.display());
    }
}

#[test]
fn nested_writer_lock_cleanup_follows_moved_metadata_without_unlinking_a_recreated_path() {
    let f = Fixture::new();
    let directory = f.root.join("metadata");
    let backup = f.root.join("metadata-backup");
    std::fs::create_dir(&directory).unwrap();
    let custody = NestedGitLock::acquire(&directory.join("index.lock")).unwrap();
    std::fs::rename(&directory, &backup).unwrap();
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(directory.join("index.lock"), "different writer").unwrap();
    drop(custody);
    assert!(!backup.join("index.lock").exists());
    assert_eq!(
        std::fs::read_to_string(directory.join("index.lock")).unwrap(),
        "different writer"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn parent_and_child_clean_filters_are_refused_before_status_can_execute_them() {
    for child_filter in [false, true] {
        let f = Fixture::new();
        let root = f.root.canonicalize().unwrap();
        child(&root, "game", true);
        let checkout = if child_filter {
            root.join("game")
        } else {
            root.clone()
        };
        commit(&checkout, ".gitattributes", "* filter=probe\n");
        if child_filter {
            git_cmd(&root, &["add", "game"]);
            git_cmd(&root, &["commit", "-m", "child attributes"]);
        }
        let sentinel = root.parent().unwrap().join("filter-must-not-execute");
        let quoted = sentinel.to_str().unwrap().replace('\'', "'\"'\"'");
        git_cmd(
            &checkout,
            &[
                "config",
                "filter.probe.clean",
                &format!("printf executed > '{quoted}'; cat"),
            ],
        );
        let path = if child_filter {
            "index.html"
        } else {
            "game.txt"
        };
        std::fs::write(
            checkout.join(path),
            "dirty bytes that trigger a clean filter\n",
        )
        .unwrap();
        let authority = Authority::new(root.parent().unwrap().join("filter-authority"));
        let error = authority
            .review(&root, "owner", &|| Ok(()))
            .await
            .unwrap_err();
        assert!(error.contains("filters"), "{error}");
        assert!(
            !sentinel.exists(),
            "filter ran before refusal, child={child_filter}"
        );
        assert!(root.join("game/.git").exists());
    }
}

#[tokio::test]
async fn packed_topic_branch_without_loose_parent_lands_with_original_history_retained() {
    let p = prepared_branch(true, Some("topic/feature")).await;
    assert!(!p.root.join("game/.git/refs/heads/topic").exists());
    land(&p).await.unwrap();
    assert_eq!(
        p.authority.inspect(&p.root).await.unwrap().classification,
        "candidate-installed"
    );
    assert_eq!(
        git_cmd(
            &p.root,
            &[
                "--git-dir",
                p.root.join("game/.git.cadre-backup").to_str().unwrap(),
                "symbolic-ref",
                "HEAD"
            ]
        ),
        "refs/heads/topic/feature"
    );
    assert_eq!(
        git_cmd(
            &p.root,
            &[
                "--git-dir",
                p.root.join("game/.git.cadre-backup").to_str().unwrap(),
                "rev-parse",
                "HEAD"
            ]
        ),
        p.nested_head
    );
}

#[tokio::test]
async fn tracked_backup_negations_refuse_original_review_and_candidate_landing_before_metadata_moves(
) {
    let f = Fixture::new();
    let root = f.root.canonicalize().unwrap();
    child(&root, "game", true);
    commit(&root, ".gitignore", "!.git.cadre-backup/\n");
    let authority = Authority::new(root.parent().unwrap().join("negation-authority"));
    let error = authority
        .review(&root, "owner", &|| Ok(()))
        .await
        .unwrap_err();
    assert!(error.contains("backup protection"), "{error}");
    assert!(root.join("game/.git").exists());

    let p = prepared(true).await;
    commit(&p.thread.worktree, ".gitignore", "!.git.cadre-backup/\n");
    let candidate = git::head(&p.thread.worktree).await.unwrap();
    let index = std::fs::read(p.root.join(".git/index")).unwrap();
    let exclude = std::fs::read(p.root.join(".git/info/exclude")).unwrap();
    let error = p
        .authority
        .begin_landing(&p.root, &candidate, &p.thread.worktree, true)
        .await
        .err()
        .unwrap();
    assert!(error.contains("backup protection"), "{error}");
    assert_eq!(std::fs::read(p.root.join(".git/index")).unwrap(), index);
    assert_eq!(
        std::fs::read(p.root.join(".git/info/exclude")).unwrap(),
        exclude
    );
    assert!(p.root.join("game/.git").exists());
    assert!(!p.root.join("game/.git.cadre-backup").exists());
}

#[tokio::test]
async fn real_child_staging_and_ref_updates_cannot_enter_while_conversion_holds_writer_custody() {
    let p = prepared(true).await;
    let checkout = p.root.join("game");
    let tree = git_cmd(&checkout, &["rev-parse", "HEAD^{tree}"]);
    let alternate = git_cmd(
        &checkout,
        &[
            "commit-tree",
            &tree,
            "-p",
            &p.nested_head,
            "-m",
            "unused concurrent ref target",
        ],
    );
    let attempted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = attempted.clone();
    let paths = nested_lock_paths(&p.snapshot, false);
    let admission: crate::coordinator::LandingAdmission = std::sync::Arc::new(move || {
        if paths.iter().all(|path| path.exists())
            && !observed.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            let index = std::fs::read(checkout.join(".git/index")).unwrap();
            for args in [
                vec!["add", "index.html"],
                vec!["update-ref", "refs/heads/nested-main", alternate.as_str()],
            ] {
                let output = cadre_process::command("git")
                    .current_dir(&checkout)
                    .args(args)
                    .output()
                    .map_err(message)?;
                assert!(
                    !output.status.success(),
                    "ordinary child writer entered held custody"
                );
                assert!(
                    String::from_utf8_lossy(&output.stderr).contains("lock"),
                    "{:?}",
                    output.stderr
                );
            }
            assert_eq!(std::fs::read(checkout.join(".git/index")).unwrap(), index);
        }
        Ok(())
    });
    p.engine
        .land_admitted(
            &p.root,
            p.thread.id,
            p.thread.revision,
            p.thread.landing.as_ref().unwrap().id,
            true,
            Some(admission),
            true,
        )
        .await
        .unwrap();
    assert!(attempted.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        p.authority.inspect(&p.root).await.unwrap().classification,
        "candidate-installed"
    );
}

#[tokio::test]
async fn crash_after_atomic_index_backup_reuses_only_exact_custody_without_overwrite() {
    for tamper in [false, true] {
        let p = prepared(true).await;
        let original = std::fs::read(p.root.join(".git/index")).unwrap();
        faults()
            .lock()
            .unwrap()
            .insert(p.root.clone(), "index-backup-created".into());
        assert!(land(&p).await.unwrap_err().contains("index-backup-created"));
        let inspection = p.authority.inspect(&p.root).await.unwrap();
        assert_eq!(inspection.snapshot.unwrap().phase, Phase::Accepted);
        assert_eq!(inspection.classification, "original-intact");
        let backup = p
            .authority
            .path
            .join(format!("{}.index", p.snapshot.id.simple()));
        assert_eq!(std::fs::read(&backup).unwrap(), original);
        if tamper {
            std::fs::write(&backup, "retained owner sentinel").unwrap();
        }
        if tamper {
            assert!(land(&p).await.unwrap_err().contains("not overwritten"));
            assert_eq!(
                std::fs::read_to_string(&backup).unwrap(),
                "retained owner sentinel"
            );
            assert!(p.root.join("game/.git").exists());
            assert_eq!(std::fs::read(p.root.join(".git/index")).unwrap(), original);
        } else {
            land(&p).await.unwrap();
            assert_eq!(std::fs::read(&backup).unwrap(), original);
            assert_eq!(
                p.authority.inspect(&p.root).await.unwrap().classification,
                "candidate-installed"
            );
        }
    }
}

#[tokio::test]
async fn shared_nested_worktree_administration_is_refused_without_breaking_other_checkout() {
    let f = Fixture::new();
    let root = f.root.canonicalize().unwrap();
    let head = child(&root, "game", true);
    let sibling = root.parent().unwrap().join("sibling-game");
    git_cmd(
        &root.join("game"),
        &[
            "worktree",
            "add",
            "-b",
            "sibling",
            sibling.to_str().unwrap(),
        ],
    );
    let metadata = std::fs::read(sibling.join(".git")).unwrap();
    let authority = Authority::new(root.parent().unwrap().join("shared-worktree-authority"));
    let error = authority
        .review(&root, "owner", &|| Ok(()))
        .await
        .unwrap_err();
    assert!(error.contains("worktrees namespace"), "{error}");
    assert_eq!(std::fs::read(sibling.join(".git")).unwrap(), metadata);
    assert_eq!(git::head(&sibling).await.unwrap(), head);
    assert!(root.join("game/.git").exists());
    assert!(!root.join("game/.git.cadre-backup").exists());
}

#[tokio::test]
async fn any_preexisting_worktrees_namespace_is_retained_and_refuses_review() {
    for directory in [false, true] {
        let f = Fixture::new();
        let root = f.root.canonicalize().unwrap();
        child(&root, "game", true);
        let namespace = root.join("game/.git/worktrees");
        if directory {
            std::fs::create_dir(&namespace).unwrap();
        } else {
            std::fs::write(&namespace, "interrupted registration sentinel").unwrap();
        }
        let index = std::fs::read(root.join(".git/index")).unwrap();
        let head = git::head(&root).await.unwrap();
        let authority = Authority::new(root.parent().unwrap().join("namespace-authority"));
        let error = authority
            .review(&root, "owner", &|| Ok(()))
            .await
            .unwrap_err();
        assert!(error.contains("worktrees namespace"), "{error}");
        assert_eq!(std::fs::read(root.join(".git/index")).unwrap(), index);
        assert_eq!(git::head(&root).await.unwrap(), head);
        if directory {
            assert!(namespace.is_dir());
        } else {
            assert_eq!(
                std::fs::read_to_string(namespace).unwrap(),
                "interrupted registration sentinel"
            );
        }
        assert!(root.join("game/.git").exists());
    }
}

#[tokio::test]
async fn split_indexes_refuse_review_consent_and_landing_without_rewriting_custody() {
    for boundary in ["review", "consent", "landing"] {
        let p = prepared(true).await;
        let review = if boundary == "consent" {
            Some(
                p.authority
                    .review(&p.root, "owner", &|| Ok(()))
                    .await
                    .unwrap(),
            )
        } else {
            None
        };
        git_cmd(&p.root, &["update-index", "--split-index"]);
        let shared = git_cmd(&p.root, &["rev-parse", "--shared-index-path"]);
        assert!(!shared.is_empty());
        let shared = p.root.join(shared);
        let index = std::fs::read(p.root.join(".git/index")).unwrap();
        let shared_bytes = std::fs::read(&shared).unwrap();
        let error = match boundary {
            "review" => p
                .authority
                .review(&p.root, "owner", &|| Ok(()))
                .await
                .unwrap_err(),
            "consent" => p
                .authority
                .accept(&p.root, "owner", review.unwrap().id, &|| Ok(()))
                .await
                .unwrap_err(),
            _ => land(&p).await.unwrap_err(),
        };
        assert!(error.contains("Split Git indexes"), "{boundary}: {error}");
        assert_eq!(std::fs::read(p.root.join(".git/index")).unwrap(), index);
        assert_eq!(std::fs::read(&shared).unwrap(), shared_bytes);
        assert_eq!(git::head(&p.root).await.unwrap(), p.original);
        assert!(p.root.join("game/.git").exists());
        assert!(!p.root.join("game/.git.cadre-backup").exists());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn real_worktree_registration_started_before_custody_cannot_cross_namespace_gate() {
    use std::os::unix::fs::PermissionsExt as _;
    let p = prepared(true).await;
    let checkout = p.root.join("game");
    let started = p.root.parent().unwrap().join("registration-started");
    let resume = p.root.parent().unwrap().join("registration-resume");
    // Pause a real worktree add after its initial inventory, at new-branch publication,
    // before its later worktrees/<id> mkdir. Existing current-branch locks do not block it.
    let hook = checkout.join(".git/hooks/reference-transaction");
    std::fs::write(&hook, format!("#!/bin/sh\nif test \"$1\" = prepared; then\n touch '{}'\n n=0\n while ! test -f '{}'; do\n  sleep .01\n  n=$((n + 1))\n  test \"$n\" -lt 2000 || exit 1\n done\nfi\n", started.display(), resume.display())).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
    let sibling = p.root.parent().unwrap().join("late-registered-sibling");
    let writer = cadre_process::command("git")
        .current_dir(&checkout)
        .args([
            "worktree",
            "add",
            "-b",
            "late-registration",
            sibling.to_str().unwrap(),
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !started.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "real Git branch hook never started"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let writer = std::sync::Arc::new(Mutex::new(Some(writer)));
    let paths = nested_lock_paths(&p.snapshot, false);
    let observed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let attempted = observed.clone();
    let parent_index = std::fs::read(p.root.join(".git/index")).unwrap();
    let child_index = std::fs::read(checkout.join(".git/index")).unwrap();
    let child_head = p.nested_head.clone();
    let admission: crate::coordinator::LandingAdmission = std::sync::Arc::new(move || {
        if paths.iter().all(|path| path.exists())
            && !attempted.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            std::fs::write(&resume, "resume").unwrap();
            let output = writer
                .lock()
                .unwrap()
                .take()
                .unwrap()
                .wait_with_output()
                .unwrap();
            assert!(
                !output.status.success(),
                "pre-inventoried Git registration crossed held gate"
            );
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("Not a directory"),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let detached = checkout.parent().unwrap().join("late-detached-sibling");
            let output = cadre_process::command("git")
                .current_dir(&checkout)
                .args(["worktree", "add", "--detach", detached.to_str().unwrap()])
                .output()
                .unwrap();
            assert!(!output.status.success());
            assert!(!sibling.join(".git").exists());
            assert!(!detached.join(".git").exists());
            assert_eq!(
                std::fs::read(checkout.join(".git/index")).unwrap(),
                child_index
            );
            assert_eq!(git_cmd(&checkout, &["rev-parse", "HEAD"]), child_head);
        }
        Ok(())
    });
    p.engine
        .land_admitted(
            &p.root,
            p.thread.id,
            p.thread.revision,
            p.thread.landing.as_ref().unwrap().id,
            true,
            Some(admission),
            true,
        )
        .await
        .unwrap();
    assert!(observed.load(std::sync::atomic::Ordering::SeqCst));
    assert!(
        !p.root.join("game/.git.cadre-backup/worktrees").exists(),
        "anchored gate cleanup follows relocated administration"
    );
    assert_eq!(
        p.authority.inspect(&p.root).await.unwrap().classification,
        "candidate-installed"
    );
    let backup = p
        .authority
        .path
        .join(format!("{}.index", p.snapshot.id.simple()));
    assert_eq!(std::fs::read(backup).unwrap(), parent_index);
}

#[tokio::test]
async fn retained_registration_gate_keeps_terminal_reconciliation_uncertain() {
    let p = prepared(true).await;
    let source = git::head(&p.thread.worktree).await.unwrap();
    drop(
        p.authority
            .begin_landing(&p.root, &source, &p.thread.worktree, true)
            .await
            .unwrap(),
    );
    let namespace = p.root.join("game/.git/worktrees");
    std::fs::write(&namespace, "gate retained after process death").unwrap();
    let inspected = p.authority.inspect(&p.root).await.unwrap();
    assert_eq!(inspected.classification, "manual-recovery-required");
    assert!(p.authority.pending(&p.root).unwrap());
    assert_eq!(
        std::fs::read_to_string(&namespace).unwrap(),
        "gate retained after process death"
    );
    assert_eq!(git::head(&p.root).await.unwrap(), p.original);
    assert!(p.root.join("game/.git").exists());
}
