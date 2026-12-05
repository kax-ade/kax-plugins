use super::*;

#[test]
fn split_enablement_is_one_time_and_preserves_explicit_disable() {
    let dir = tempfile::tempdir().unwrap();
    crate::paths::set_plugin_enabled(dir.path(), PLUGIN_ID, true).unwrap();
    crate::paths::migrate_zero_plugins(dir.path()).unwrap();
    assert!(crate::paths::read_enabled_plugins(dir.path()).contains(HELP_PLUGIN_ID));
    crate::paths::set_plugin_enabled(dir.path(), HELP_PLUGIN_ID, false).unwrap();
    crate::paths::migrate_zero_plugins(dir.path()).unwrap();
    assert!(!crate::paths::read_enabled_plugins(dir.path()).contains(HELP_PLUGIN_ID));
}

#[test]
fn new_installs_do_not_enable_the_other_package_and_inherited_settings_are_independent() {
    let fresh = tempfile::tempdir().unwrap();
    crate::paths::migrate_zero_plugins(fresh.path()).unwrap();
    crate::paths::set_plugin_enabled(fresh.path(), PLUGIN_ID, true).unwrap();
    crate::paths::migrate_zero_plugins(fresh.path()).unwrap();
    assert!(!crate::paths::read_enabled_plugins(fresh.path()).contains(HELP_PLUGIN_ID));
    let old = tempfile::tempdir().unwrap();
    crate::paths::write_plugin_config(
        old.path(),
        PLUGIN_ID,
        &BTreeMap::from([
            ("server".into(), "https://zero.alayalab.ai".into()),
            ("godotPath".into(), "/my/godot".into()),
        ]),
    )
    .unwrap();
    crate::paths::migrate_zero_plugins(old.path()).unwrap();
    assert_eq!(
        crate::paths::read_plugin_config(old.path(), HELP_PLUGIN_ID)["godotPath"],
        "/my/godot"
    );
    crate::paths::write_plugin_config(
        old.path(),
        HELP_PLUGIN_ID,
        &BTreeMap::from([("server".into(), "https://zero-staging.alayalab.ai".into())]),
    )
    .unwrap();
    crate::paths::migrate_zero_plugins(old.path()).unwrap();
    assert_eq!(
        crate::paths::read_plugin_config(old.path(), HELP_PLUGIN_ID)["server"],
        "https://zero-staging.alayalab.ai"
    );
    assert_eq!(
        crate::paths::read_plugin_config(old.path(), PLUGIN_ID)["server"],
        "https://zero.alayalab.ai"
    );
}

#[tokio::test]
async fn packages_share_credentials_and_directory_locks_but_not_task_lifetimes() {
    use crate::plugins::ServicePlugin;
    let temp = tempfile::tempdir().unwrap();
    let (sync, _, root, _, state) = super::push_tests::fixture(temp.path());
    let help = sync.help_router();
    sync.set_enabled(true);
    help.set_enabled(true);
    assert_eq!(
        help.secret(&state.server, "token"),
        sync.secret(&state.server, "token")
    );
    assert_eq!(help.secret("https://zero.alayalab.ai", "token"), None);
    assert!(Arc::ptr_eq(&sync.lock(&root), &help.lock(&root)));
    assert_eq!(
        sync.dir(&root, &state.server),
        help.dir(&root, &state.server)
    );
    assert_ne!(
        sync.dir(&root, &state.server),
        sync.dir(&root, "https://zero.alayalab.ai")
    );
    let source_task = tokio::spawn(std::future::pending::<()>());
    let helper_task = tokio::spawn(std::future::pending::<()>());
    sync.0.tasks.lock().unwrap().insert(
        temp.path().join("source"),
        ("aa".into(), source_task.abort_handle(), PLUGIN_ID),
    );
    sync.0.tasks.lock().unwrap().insert(
        temp.path().join("help"),
        ("bb".into(), helper_task.abort_handle(), HELP_PLUGIN_ID),
    );
    sync.set_enabled(false);
    assert!(source_task.await.unwrap_err().is_cancelled());
    assert!(!helper_task.is_finished());
    assert!(help.0.enabled.load(Ordering::SeqCst));
    assert!(help.secret(&state.server, "token").is_some());
    help.set_enabled(false);
    assert!(helper_task.await.unwrap_err().is_cancelled());
    help.put_secret(&state.server, "token", None).unwrap();
    assert!(sync.secret(&state.server, "token").is_none());
}

#[test]
fn native_admission_checks_package_contribution_and_assistance_binding() {
    let temp = tempfile::tempdir().unwrap();
    let (sync, _, _, _, mut state) = super::push_tests::fixture(temp.path());
    let help = sync.help_router();
    let mut call = PluginCall {
        r#type: PluginCall::TYPE.into(),
        plugin_id: PLUGIN_ID.into(),
        contribution_id: "cadre.gear-zero-sync.editor".into(),
        instance_id: None,
        request_id: None,
        method: "help.claim".into(),
        context: cadre_protocol::generated::PluginContextRef {
            machine_id: "local".into(),
            session_id: None,
            workspace_path: None,
        },
        params: None,
    };
    assert!(sync.authorize_method(&call).is_err());
    call.plugin_id = HELP_PLUGIN_ID.into();
    call.contribution_id = "cadre.gear-zero-help.editor".into();
    assert!(help.authorize_method(&call).is_ok());
    assert!(sync.authorize_method(&call).is_err());
    call.method = "task.start".into();
    assert!(help.authorize_method(&call).is_err());
    call.contribution_id = "cadre.gear-zero-help.delivery".into();
    assert!(help.authorize_method(&call).is_ok());
    call.method = "games.list".into();
    assert!(help.authorize_method(&call).is_err());
    assert!(help.authorize_project(&state, "project.configure").is_err());
    state.binding = Some(json!({"gameId":"game", "helpRequestId":"help"}));
    assert!(help.authorize_project(&state, "task.start").is_ok());
    assert!(sync.authorize_project(&state, "task.start").is_err());
    assert!(sync.authorize_project(&state, "task.poll").is_ok());
    assert!(sync.authorize_action(&state, "upload").is_ok()); // Project admission rejects the help binding above.
    assert!(help.authorize_action(&state, "push").is_err());
    state.action = "upload".into();
    state.server_job = Some("legacy".into());
    assert!(sync.authorize_action(&state, "resume").is_ok());
}

#[test]
fn github_is_enabled_once_wherever_git_was_and_a_later_disable_holds() {
    let dir = tempfile::tempdir().unwrap();
    crate::paths::set_plugin_enabled(dir.path(), "cadre.git-panel", true).unwrap();
    crate::paths::migrate_forge_split(dir.path()).unwrap();
    assert!(crate::paths::read_enabled_plugins(dir.path()).contains("cadre.github"));
    crate::paths::set_plugin_enabled(dir.path(), "cadre.github", false).unwrap();
    crate::paths::migrate_forge_split(dir.path()).unwrap();
    assert!(!crate::paths::read_enabled_plugins(dir.path()).contains("cadre.github"));
    let fresh = tempfile::tempdir().unwrap();
    crate::paths::migrate_forge_split(fresh.path()).unwrap();
    crate::paths::set_plugin_enabled(fresh.path(), "cadre.git-panel", true).unwrap();
    crate::paths::migrate_forge_split(fresh.path()).unwrap();
    assert!(!crate::paths::read_enabled_plugins(fresh.path()).contains("cadre.github"));
}

#[test]
fn git_is_enabled_once_everywhere_with_github_only_where_git_was_off() {
    // A machine that never wrote plugins.json: Git and GitHub both come on.
    let fresh = tempfile::tempdir().unwrap();
    crate::paths::migrate_forge_split(fresh.path()).unwrap();
    crate::paths::migrate_git_default(fresh.path()).unwrap();
    let enabled = crate::paths::read_enabled_plugins(fresh.path());
    assert!(enabled.contains("cadre.git-panel"), "{enabled:?}");
    assert!(enabled.contains("cadre.github"), "{enabled:?}");
    // A later disable holds across the next start.
    crate::paths::set_plugin_enabled(fresh.path(), "cadre.git-panel", false).unwrap();
    crate::paths::migrate_git_default(fresh.path()).unwrap();
    assert!(!crate::paths::read_enabled_plugins(fresh.path()).contains("cadre.git-panel"));
    // A machine that already had Git on and turned GitHub off keeps GitHub off.
    let had_git = tempfile::tempdir().unwrap();
    crate::paths::set_plugin_enabled(had_git.path(), "cadre.git-panel", true).unwrap();
    crate::paths::migrate_forge_split(had_git.path()).unwrap();
    crate::paths::set_plugin_enabled(had_git.path(), "cadre.github", false).unwrap();
    crate::paths::migrate_git_default(had_git.path()).unwrap();
    let enabled = crate::paths::read_enabled_plugins(had_git.path());
    assert!(enabled.contains("cadre.git-panel"), "{enabled:?}");
    assert!(!enabled.contains("cadre.github"), "{enabled:?}");
}

#[test]
fn git_default_leaves_a_plugin_awaiting_a_permission_answer_off() {
    for (pending_id, git_on, github_on) in [
        ("cadre.git-panel", false, false),
        ("cadre.github", true, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        crate::paths::migrate_forge_split(dir.path()).unwrap();
        let question = crate::paths::AwaitingAnswer {
            id: "q-1".into(),
            version: "9.9.9".into(),
            permissions: vec!["network".into()],
        };
        crate::paths::mark_awaiting_permission_answer(dir.path(), pending_id, question).unwrap();
        crate::paths::migrate_git_default(dir.path()).unwrap();
        let enabled = crate::paths::read_enabled_plugins(dir.path());
        assert_eq!(
            enabled.contains("cadre.git-panel"),
            git_on,
            "{pending_id}: {enabled:?}"
        );
        assert_eq!(
            enabled.contains("cadre.github"),
            github_on,
            "{pending_id}: {enabled:?}"
        );
        // Stamped all the same: the answer, when it comes, is the person's.
        crate::paths::set_plugin_enabled(dir.path(), "cadre.git-panel", false).unwrap();
        crate::paths::migrate_git_default(dir.path()).unwrap();
        assert!(!crate::paths::read_enabled_plugins(dir.path()).contains("cadre.git-panel"));
    }
}

#[test]
fn core_default_is_enabled_once_on_fresh_and_existing_machines() {
    for existing in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        if existing {
            crate::paths::set_plugin_enabled(dir.path(), "cadre.asset-studio", true).unwrap();
        }
        crate::paths::migrate_core_default(dir.path()).unwrap();
        let enabled = crate::paths::read_enabled_plugins(dir.path());
        assert!(enabled.contains("cadre.core"));
        assert_eq!(enabled.contains("cadre.asset-studio"), existing);
        crate::paths::set_plugin_enabled(dir.path(), "cadre.core", false).unwrap();
        crate::paths::migrate_core_default(dir.path()).unwrap();
        assert!(!crate::paths::read_enabled_plugins(dir.path()).contains("cadre.core"));
    }
}

#[test]
fn core_default_does_not_answer_pending_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let question = crate::paths::AwaitingAnswer {
        id: "core-question".into(),
        version: "9.9.9".into(),
        permissions: vec!["network".into()],
    };
    crate::paths::mark_awaiting_permission_answer(dir.path(), "cadre.core", question).unwrap();
    crate::paths::migrate_core_default(dir.path()).unwrap();
    assert!(!crate::paths::read_enabled_plugins(dir.path()).contains("cadre.core"));
    crate::paths::set_plugin_enabled(dir.path(), "cadre.core", false).unwrap();
    crate::paths::migrate_core_default(dir.path()).unwrap();
    assert!(!crate::paths::read_enabled_plugins(dir.path()).contains("cadre.core"));
}
