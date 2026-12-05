use super::*;
use crate::plugins::ServicePlugin;
use cadre_archive::{ArchiveError, HttpResponse};
const SERVER: &str = "http://127.0.0.1:8082";
struct NoSessions;
impl crate::asset_studio::SessionWorkspaces for NoSessions {
    fn cwd_of(&self, _: &str) -> Option<String> {
        None
    }
}
#[cfg(target_os = "macos")]
struct Local;
#[cfg(target_os = "macos")]
impl ReplyContext for Local {
    fn connection_id(&self) -> &str {
        "arcade-local"
    }
    fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
}
struct Cloud {
    me: Mutex<Value>,
    game: Mutex<Value>,
    calls: Mutex<Vec<HttpRequest>>,
    fail_write: AtomicBool,
    #[allow(clippy::type_complexity)] // one-shot fake GET boundary injection
    after_game: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}
#[async_trait::async_trait]
impl HttpTransport for Cloud {
    async fn send(&self, request: HttpRequest) -> std::result::Result<HttpResponse, ArchiveError> {
        let path = request
            .url
            .strip_prefix(&format!("{SERVER}/api/desktop"))
            .unwrap();
        self.calls.lock().unwrap().push(request.clone());
        let value = match (request.method, path) {
            ("GET", "/me") => self.me.lock().unwrap().clone(),
            ("GET", "/games/game?coverPreview=true") => {
                let result = self.game.lock().unwrap().clone();
                if let Some(callback) = self.after_game.lock().unwrap().take() {
                    callback();
                }
                result
            }
            ("POST", "/games/game/publish") => json!({"pageUrl":"/game/public"}),
            ("PUT", "/games/game/remix-permission") => json!({"allowRemix":true}),
            _ => panic!("unexpected {} {path}", request.method),
        };
        Ok(HttpResponse {
            status: if request.method != "GET" && self.fail_write.load(Ordering::SeqCst) {
                500
            } else {
                200
            },
            body: serde_json::to_vec(&value).unwrap(),
        })
    }
}
fn fixture(root: &Path) -> (Router, Arc<Cloud>, PathBuf, State) {
    let cloud = Arc::new(Cloud {
        me: Mutex::new(
            json!({"id":"owner","capabilities":{"publicationChoices":1,"remixPermission":1}}),
        ),
        game: Mutex::new(
            json!({"gameId":"game","title":"Garden","role":"owner","busy":false,"allowRemix":false,"remixSettingsAvailable":true,"publication":{"uploadedVersion":{"id":"v2","number":2},"publishedVersion":{"id":"v1","number":1}}}),
        ),
        calls: Mutex::new(vec![]),
        fail_write: AtomicBool::new(false),
        after_game: Mutex::new(None),
    });
    let granted = root.to_string_lossy().into_owned();
    let authorizer = StudioAuthorizer::new(
        Arc::new(NoSessions),
        Arc::new(cadre_fs::FsAuthorizer::new(
            cadre_fs::FsRootSources::new()
                .projects(move || vec![cadre_fs::RootSource::new("arcade", granted.clone())])
                .build(),
            Arc::new(|_| Some(Role::Owner)),
        )),
    );
    let mut router = Router::new(authorizer, root.join("daemon"));
    Arc::get_mut(&mut router.0).unwrap().http = cloud.clone();
    router
        .put_secret(SERVER, "token", Some("arcade-test-token".into()))
        .unwrap();
    router.set_enabled(true);
    let mut state = State::new(root, SERVER.into());
    state.phase = "ready".into();
    state.account_id = Some("owner".into());
    state.binding = Some(json!({"gameId":"game","title":"Garden"}));
    let dir = router.dir(root, SERVER);
    save(&dir.join("state.json"), &state).unwrap();
    (router, cloud, dir, state)
}
async fn call(
    router: &Router,
    root: &Path,
    dir: &Path,
    method: &str,
    params: Value,
) -> Result<Value> {
    router
        .arcade_call(root, dir, SERVER, method, &params, router.generation())
        .await
}
fn writes(cloud: &Cloud) -> Vec<HttpRequest> {
    cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.method != "GET")
        .cloned()
        .collect()
}

#[tokio::test]
async fn arcade_preparation_reads_only_and_commit_targets_reviewed_version_once_without_player_notifications(
) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (r, c, d, _) = fixture(&root);
    let inspected = call(&r, &root, &d, "arcade.inspect", json!({}))
        .await
        .unwrap();
    assert_eq!(inspected["title"], "Garden");
    assert!(writes(&c).is_empty());
    let prepared = call(&r, &root, &d, "arcade.prepare", json!({"action":"publish"}))
        .await
        .unwrap();
    assert!(writes(&c).is_empty());
    let params = json!({"token":prepared["token"],"versionId":"injected","allowRemix":true});
    assert_eq!(
        call(&r, &root, &d, "arcade.commit", params.clone())
            .await
            .unwrap()["committed"],
        true
    );
    let sent = writes(&c);
    assert_eq!(sent.len(), 1);
    let body: Value = serde_json::from_slice(sent[0].body.as_ref().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"versionId":"v2","notifyPlayers":false,"operationId":prepared["token"]})
    );
    assert!(call(&r, &root, &d, "arcade.commit", params).await.is_err());
    assert_eq!(writes(&c).len(), 1);
    assert_eq!(
        c.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.url.ends_with("/me"))
            .count(),
        3
    );
}

#[tokio::test]
async fn arcade_commit_rechecks_cloud_identity_ownership_versions_and_capabilities() {
    for change in [
        "account",
        "game",
        "role",
        "busy",
        "uploaded",
        "published",
        "title",
        "remix",
        "remix-available",
        "capability",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (r, c, d, _) = fixture(root);
        let p = call(&r, root, &d, "arcade.prepare", json!({"action":"publish"}))
            .await
            .unwrap();
        if change == "account" {
            c.me.lock().unwrap()["id"] = json!("other");
        } else if change == "capability" {
            c.me.lock().unwrap()["capabilities"]["publicationChoices"] = json!(0);
        } else {
            let mut g = c.game.lock().unwrap();
            match change {
                "game" => g["gameId"] = json!("different"),
                "role" => g["role"] = json!("editor"),
                "busy" => g["busy"] = json!(true),
                "uploaded" => g["publication"]["uploadedVersion"]["id"] = json!("v3"),
                "published" => g["publication"]["publishedVersion"]["id"] = json!("v0"),
                "title" => g["title"] = json!("Other title"),
                "remix" => g["allowRemix"] = json!(true),
                "remix-available" => g["remixSettingsAvailable"] = json!(false),
                _ => unreachable!(),
            }
        }
        assert!(
            call(&r, root, &d, "arcade.commit", json!({"token":p["token"]}))
                .await
                .is_err(),
            "{change}"
        );
        assert!(writes(&c).is_empty(), "{change}");
    }
}

#[tokio::test]
async fn arcade_tokens_expire_are_origin_root_and_credential_bound_and_are_consumed_on_uncertain_write(
) {
    for change in [
        "expire",
        "credential",
        "binding",
        "root",
        "origin",
        "disable",
        "write",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (r, c, d, mut s) = fixture(root);
        let p = call(&r, root, &d, "arcade.prepare", json!({"action":"publish"}))
            .await
            .unwrap();
        let mut target = d.clone();
        let mut origin = SERVER;
        match change {
            "expire" => {
                r.0.arcade.lock().unwrap().get_mut(&d).unwrap().expires = std::time::Instant::now()
            }
            "credential" => r
                .put_secret(SERVER, "token", Some("changed".into()))
                .unwrap(),
            "binding" => {
                s.binding.as_mut().unwrap()["gameId"] = json!("other");
                save(&d.join("state.json"), &s).unwrap();
            }
            "root" => target = root.join("different"),
            "origin" => origin = "https://gearzero.ai",
            "disable" => {
                r.set_enabled(false);
                r.set_enabled(true);
            }
            "write" => c.fail_write.store(true, Ordering::SeqCst),
            _ => unreachable!(),
        }
        let result = r
            .arcade_call(
                root,
                &target,
                origin,
                "arcade.commit",
                &json!({"token":p["token"]}),
                r.generation(),
            )
            .await;
        assert!(result.is_err(), "{change}");
        assert_eq!(writes(&c).len(), usize::from(change == "write"));
        if change == "write" {
            assert_eq!(result.unwrap_err().code, "ARCADE_UNCERTAIN");
            assert!(
                call(&r, root, &d, "arcade.commit", json!({"token":p["token"]}))
                    .await
                    .is_err()
            );
            assert_eq!(writes(&c).len(), 1);
        }
    }
}

#[tokio::test]
async fn arcade_remix_requires_explicit_boolean_and_fresh_owner_capability_and_sends_only_permission(
) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (r, c, d, _) = fixture(root);
    for value in [Value::Null, json!("true"), json!(false)] {
        assert!(call(
            &r,
            root,
            &d,
            "arcade.prepare",
            json!({"action":"remix","allowRemix":value})
        )
        .await
        .is_err());
    }
    let p = call(
        &r,
        root,
        &d,
        "arcade.prepare",
        json!({"action":"remix","allowRemix":true}),
    )
    .await
    .unwrap();
    call(&r, root, &d, "arcade.commit", json!({"token":p["token"]}))
        .await
        .unwrap();
    let sent = writes(&c);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].url.ends_with("/remix-permission"));
    assert_eq!(
        serde_json::from_slice::<Value>(sent[0].body.as_ref().unwrap()).unwrap(),
        json!({"allowRemix":true})
    );
    for field in ["role", "available", "capability"] {
        match field {
            "role" => c.game.lock().unwrap()["role"] = json!("editor"),
            "available" => c.game.lock().unwrap()["remixSettingsAvailable"] = json!(false),
            _ => c.me.lock().unwrap()["capabilities"]["remixPermission"] = json!(0),
        };
        assert!(call(
            &r,
            root,
            &d,
            "arcade.prepare",
            json!({"action":"remix","allowRemix":true})
        )
        .await
        .is_err());
    }
}

#[tokio::test]
async fn arcade_rechecks_local_binding_and_credentials_after_final_cloud_read() {
    for change in ["binding", "credential", "disable"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (r, c, d, mut state) = fixture(root);
        let p = call(&r, root, &d, "arcade.prepare", json!({"action":"publish"}))
            .await
            .unwrap();
        let router = r.clone();
        let dir = d.clone();
        *c.after_game.lock().unwrap() = Some(Box::new(move || match change {
            "binding" => {
                state.binding = Some(json!({"gameId":"other"}));
                save(&dir.join("state.json"), &state).unwrap();
            }
            "credential" => router
                .put_secret(SERVER, "token", Some("late-change".into()))
                .unwrap(),
            _ => router.set_enabled(false),
        }));
        assert!(
            call(&r, root, &d, "arcade.commit", json!({"token":p["token"]}))
                .await
                .is_err()
        );
        assert!(writes(&c).is_empty());
    }
}

#[test]
fn arcade_admission_fences_help_sync_service_and_legacy_publish() {
    let temp = tempfile::tempdir().unwrap();
    let (r, _, _, mut state) = fixture(temp.path());
    let mut c = PluginCall {
        r#type: PluginCall::TYPE.into(),
        plugin_id: PLUGIN_ID.into(),
        contribution_id: "cadre.gear-zero-sync.arcade".into(),
        instance_id: None,
        request_id: None,
        method: "arcade.commit".into(),
        context: cadre_protocol::generated::PluginContextRef {
            machine_id: "local".into(),
            session_id: None,
            workspace_path: None,
        },
        params: None,
    };
    assert!(r.authorize_method(&c).is_ok());
    for contribution in [
        "cadre.gear-zero-sync.editor",
        "cadre.gear-zero-sync.service",
        "cadre.gear-zero-help.delivery",
    ] {
        c.contribution_id = contribution.into();
        assert!(r.authorize_method(&c).is_err());
    }
    c.contribution_id = "cadre.gear-zero-sync.arcade".into();
    for method in ["publish", "auth.start", "task.start", "project.bind"] {
        c.method = method.into();
        assert!(r.authorize_method(&c).is_err());
    }
    state.binding.as_mut().unwrap()["helpRequestId"] = json!("help");
    assert!(r.authorize_project(&state, "arcade.commit").is_err());
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn arcade_full_native_dispatch_resolves_trusted_workspace_and_reads_only_until_commit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (r, c, _, _) = fixture(&root);
    let mut call = PluginCall {
        r#type: PluginCall::TYPE.into(),
        plugin_id: PLUGIN_ID.into(),
        contribution_id: "cadre.gear-zero-sync.arcade".into(),
        instance_id: None,
        request_id: None,
        method: "arcade.prepare".into(),
        context: cadre_protocol::generated::PluginContextRef {
            machine_id: "local".into(),
            session_id: None,
            workspace_path: Some(root.to_string_lossy().into()),
        },
        params: Some(json!({"environment":SERVER,"action":"publish"})),
    };
    let p = r.answer(&call, &Local, r.generation()).await.unwrap();
    assert!(writes(&c).is_empty());
    call.method = "arcade.commit".into();
    call.params = Some(json!({"environment":SERVER,"token":p["token"]}));
    assert_eq!(
        r.answer(&call, &Local, r.generation()).await.unwrap()["committed"],
        true
    );
    assert_eq!(writes(&c).len(), 1);
}

#[tokio::test]
async fn arcade_early_task_and_credential_refusals_consume_the_matched_review() {
    for reason in ["task", "credentials", "help"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (r, c, d, mut state) = fixture(root);
        let p = call(&r, root, &d, "arcade.prepare", json!({"action":"publish"}))
            .await
            .unwrap();
        match reason {
            "task" => {
                state.phase = "scope".into();
                save(&d.join("state.json"), &state).unwrap();
            }
            "help" => {
                state.binding.as_mut().unwrap()["helpRequestId"] = json!("help");
                save(&d.join("state.json"), &state).unwrap();
            }
            _ => r.put_secret(SERVER, "token", None).unwrap(),
        }
        let params = json!({"token":p["token"]});
        assert!(call(&r, root, &d, "arcade.commit", params.clone())
            .await
            .is_err());
        state.phase = "ready".into();
        state
            .binding
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("helpRequestId");
        save(&d.join("state.json"), &state).unwrap();
        r.put_secret(SERVER, "token", Some("arcade-test-token".into()))
            .unwrap();
        assert!(
            call(&r, root, &d, "arcade.commit", params).await.is_err(),
            "{reason} review must not replay"
        );
        assert!(writes(&c).is_empty());
    }
}
