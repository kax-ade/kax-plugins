//! Assistance uses device auth and the existing project sync engine.
use super::*;
use base64::Engine;

pub(super) fn query(binding: &Value) -> String {
    binding["helpRequestId"]
        .as_str()
        .map(|id| format!("helpRequestId={id}"))
        .unwrap_or_default()
}

pub(super) fn route(binding: &Value, path: &str) -> String {
    let query = query(binding);
    if query.is_empty() {
        path.into()
    } else {
        format!(
            "{path}{}{query}",
            if path.contains('?') { "&" } else { "?" }
        )
    }
}

impl Router {
    pub(super) fn help_path(&self, server: &str, account: &str, id: &str) -> PathBuf {
        self.0
            .state_dir
            .join(PLUGIN_ID)
            .join("assistance")
            .join(format!(
                "{}.json",
                project::digest(format!("{server}\n{account}\n{id}").as_bytes())
            ))
    }

    pub(super) async fn help_call(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        generation: u64,
        server: &str,
        params: &Value,
    ) -> Result<Value> {
        let me = self.api(server, "GET", "/me", None, true).await?;
        if me["capabilities"]["roomAssistance"] != true {
            return Err(fail(
                "SERVER_UPGRADE_REQUIRED",
                "当前 Gear Zero 服务端尚不支持房间协助，请先升级。",
            ));
        }
        let account = text(&me, "id")?;
        if text(params, "server")? != server || text(params, "accountId")? != account {
            return Err(fail(
                "ACCOUNT_CHANGED",
                "账号或环境已变化，请刷新求助列表。",
            ));
        }
        self.check_generation(generation)?;
        if call.method == "help.list" {
            return self
                .api(
                    server,
                    "GET",
                    if params["mine"] == true {
                        "/help-requests?mine=true"
                    } else {
                        "/help-requests"
                    },
                    None,
                    true,
                )
                .await;
        }
        let id = text(params, "requestId")?;
        download::identifier(id)?;
        let path = format!("/help-requests/{id}");
        let mapping = self.help_path(server, account, id);
        match call.method.as_str() {
            "help.detail" => self.api(server, "GET", &path, None, true).await,
            "help.profile" => {
                let request = self.api(server, "GET", &path, None, true).await?;
                let requester = text(&request, "requesterId")?;
                download::identifier(requester)?;
                open(&format!("{server}/play/by/{requester}"))?;
                Ok(json!({"opened": true}))
            }
            "help.claim" | "help.release" | "help.message" | "help.messages" => {
                let _auth = self.0.auth_lock.lock().await;
                let fresh = self.api(server, "GET", "/me", None, true).await?;
                if fresh["id"] != account {
                    return Err(fail("ACCOUNT_CHANGED", "账号已变化，请刷新。"));
                }
                let (method, suffix, body) = match call.method.as_str() {
                    "help.claim" => ("POST", "claim".to_string(), None),
                    "help.release" => (
                        "POST",
                        "release".to_string(),
                        Some(json!({"summary":params["summary"].as_str().unwrap_or("")})),
                    ),
                    "help.message" => (
                        "POST",
                        "messages".to_string(),
                        Some(
                            json!({"content":text(params,"content")?,"clientMessageId":text(params,"clientMessageId")?}),
                        ),
                    ),
                    _ => (
                        "GET",
                        format!("messages?after={}", params["after"].as_u64().unwrap_or(0)),
                        None,
                    ),
                };
                self.api(server, method, &format!("{path}/{suffix}"), body, true)
                    .await
            }
            "help.attachment" => {
                let attachment = text(params, "attachmentId")?;
                download::identifier(attachment)?;
                let offset = params["offset"].as_u64().unwrap_or(0);
                if offset > 128 * 1024 * 1024 {
                    return Err(fail("ATTACHMENT_TOO_LARGE", "附件超过 128 MiB 下载限制。"));
                }
                let bytes = self
                    .bytes(
                        server,
                        "GET",
                        &format!("{path}/attachments/{attachment}?offset={offset}"),
                        None,
                        false,
                        true,
                    )
                    .await?;
                if bytes.len() > 4 * 1024 * 1024 {
                    return Err(fail(
                        "ATTACHMENT_TOO_LARGE",
                        "服务端返回的附件分块过大，请升级服务端。",
                    ));
                }
                if offset + bytes.len() as u64 > 128 * 1024 * 1024 {
                    return Err(fail("ATTACHMENT_TOO_LARGE", "附件超过 128 MiB 下载限制。"));
                }
                Ok(json!({"base64":base64::engine::general_purpose::STANDARD.encode(bytes)}))
            }
            "help.forget" => {
                let lock = self.lock(&mapping);
                let _guard = lock.lock().await;
                // No worker may start or change accounts while checking its saved receipts.
                let _auth = self.changing_account(server)?;
                let fresh = self.api(server, "GET", "/me", None, true).await?;
                if fresh["id"] != account {
                    return Err(fail("ACCOUNT_CHANGED", "账号已变化，请刷新。"));
                }
                let request = self.api(server, "GET", &path, None, true).await?;
                if request["status"] != "claimed" || request["helperId"] != account {
                    return Err(fail("HELP_NOT_CLAIMED", "请先接管此房间。"));
                }
                // The original path may no longer exist or may have been a symlink.
                // Find its receipts by identity, without reading the user's project files.
                for entry in
                    std::fs::read_dir(self.0.state_dir.join(PLUGIN_ID)).map_err(project::io)?
                {
                    let entry = entry.map_err(project::io)?;
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if name.len() != 64
                        || !name.bytes().all(|b| b.is_ascii_hexdigit())
                        || !entry.file_type().map_err(project::io)?.is_dir()
                    {
                        continue;
                    }
                    let saved = entry.path().join("state.json");
                    if !saved.exists() {
                        continue;
                    }
                    let state: State = load(&saved).map_err(|_| {
                        fail(
                            "STATE_UNREADABLE",
                            &format!(
                                "无法读取同步记录 {}；请恢复此记录后重试，避免丢失未完成任务。",
                                saved.display()
                            ),
                        )
                    })?;
                    if state.server == server
                        && state.account_id.as_deref() == Some(account)
                        && state.binding.as_ref().map(|b| &b["helpRequestId"]) == Some(&json!(id))
                        && (state.recovery_required
                            || state.server_job.is_some()
                            || state.operation.is_some()
                                && operation_dir(&entry.path(), &state)?
                                    .join("apply.json")
                                    .exists()
                            || state.phase != "ready" && state.action != "download")
                    {
                        return Err(fail(
                            "TASK_PENDING",
                            "旧项目还有待确认的上传或本地写回，请先恢复原目录并继续任务。",
                        ));
                    }
                }
                match std::fs::remove_file(&mapping) {
                    Ok(()) => (),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                    Err(error) => return Err(project::io(error)),
                }
                Ok(json!({"forgotten": true}))
            }
            "help.download" => {
                let lock = self.lock(&mapping);
                let _guard = lock.lock().await;
                let request = self.api(server, "GET", &path, None, true).await?;
                if request["status"] != "claimed" || request["helperId"] != account {
                    return Err(fail("HELP_NOT_CLAIMED", "请先接管此房间。"));
                }
                if mapping.exists() {
                    return Err(fail(
                        "HELP_ALREADY_DOWNLOADED",
                        "此协助已有本地项目，请打开项目或继续下载。",
                    ));
                }
                let mut context = call.context.clone();
                context.session_id = None;
                context.workspace_path = Some(text(params, "parent")?.into());
                let workspace = self
                    .0
                    .authorizer
                    .resolve_context(&context, &requester_of(ctx), FsAccess::Write)
                    .await?;
                let project = text(params, "name")?;
                if project.contains('/') {
                    return Err(fail("INVALID_PATH", "请输入新目录名称。"));
                }
                let target = download::new_target(Path::new(&workspace.root), project)?;
                // Keep the granted spelling (e.g. /tmp on macOS) for subsequent authorization.
                // The sync engine independently resolves and checks the real project path.
                let granted = Path::new(&workspace.root).join(project);
                // Reserve the mapping before starting a worker; a failed start removes it.
                // A process interruption leaves a visible, explicitly resettable mapping.
                save(&mapping, &granted.to_string_lossy())?;
                let reply = match self.start_download(Path::new(&workspace.root),server,
                    &json!({"server":server,"accountId":account,"gameId":request["gameId"],"helpRequestId":id,"project":project}),generation).await {
                    Ok(reply) => reply,
                    Err(error) => {
                        std::fs::remove_file(&mapping).map_err(project::io)?;
                        return Err(error);
                    }
                };
                Ok(json!({"path":target,"state":reply["state"],"active":reply["active"]}))
            }
            "help.project" | "help.resume" | "help.recover" | "help.complete" => {
                let root: String = load(&mapping)
                    .map_err(|_| fail("HELP_NOT_DOWNLOADED", "请先下载此房间的源码。"))?;
                let mut forwarded = call.clone();
                forwarded.context.session_id = None;
                forwarded.context.workspace_path = Some(root.clone());
                forwarded.contribution_id = "cadre.gear-zero-help.delivery".into();
                forwarded.method = if call.method == "help.recover" {
                    "recover"
                } else if call.method == "help.resume" {
                    "task.start"
                } else {
                    "task.poll"
                }
                .into();
                forwarded.params = Some(
                    json!({"project":".","action":"resume","environment":server,"expectedHelpRequestId":id,"expectedAccountId":account}),
                );
                if call.method != "help.complete" {
                    let mut reply = Box::pin(self.answer(&forwarded, ctx, generation)).await.map_err(|error| {
                        if call.method == "help.project" && (error.denial.as_deref() == Some("no-workspace") || matches!(error.code.as_str(), "PROJECT_IO" | "HELP_BINDING_REQUIRED")) {
                            fail("HELP_LOCAL_UNAVAILABLE", "本地目录已移动、删除或不再授权。可以恢复原目录，或重新下载到新目录；原有文件不会被删除。")
                        } else { error }
                    })?;
                    if call.method == "help.project"
                        && (reply["state"]["accountId"] != account
                            || reply["state"]["binding"]["helpRequestId"] != id)
                    {
                        return Err(fail("HELP_LOCAL_UNAVAILABLE", "本地下载记录尚未建立或关联已改变。可以重新下载到新目录，原有文件不会被删除。"));
                    }
                    // Project registration uses the canonical repo root; authorize through the
                    // saved grant above before returning that spelling to the client.
                    reply["path"] = json!(project::contained(Path::new(&root), ".")?);
                    return Ok(reply);
                }
                let workspace = self
                    .0
                    .authorizer
                    .resolve_context(&forwarded.context, &requester_of(ctx), FsAccess::Write)
                    .await?;
                let root = project::contained(Path::new(&workspace.root), ".")?;
                let dir = self.dir(&root, server);
                let lock = self.lock(&dir);
                let _guard = lock.lock().await;
                let root_lock = self.lock(&root);
                let _root_guard = root_lock.lock().await;
                let _auth = self.0.auth_lock.lock().await;
                let fresh = self.api(server, "GET", "/me", None, true).await?;
                if fresh["id"] != account {
                    return Err(fail("ACCOUNT_CHANGED", "账号已变化，请刷新。"));
                }
                let state = self.state(&root, &dir, server)?;
                if state.account_id.as_deref() != Some(account)
                    || state.binding.as_ref().map(|b| &b["helpRequestId"]) != Some(&json!(id))
                {
                    return Err(fail("ACCOUNT_CHANGED", "本地项目的账号或求助关联已改变。"));
                }
                if self.active(&dir)
                    || state.phase != "ready"
                    || state.recovery_required
                    || state.help_import_id.is_none()
                {
                    return Err(fail("HELP_DELIVERY_REQUIRED", "请先完成源码和试玩回传。"));
                }
                let base = dir.join(state.base_snapshot.as_deref().unwrap_or("base"));
                let rules = ignore::Rules::read_for(&root, &state.build, &state.source_paths)?;
                let current =
                    project::scan_scoped(&root, &state.build, false, &state.source_paths, &rules)?;
                let uploaded =
                    project::scan_scoped(&base, &state.build, false, &state.source_paths, &rules)?;
                if current != uploaded {
                    return Err(fail(
                        "HELP_LOCAL_CHANGES",
                        "仍有尚未回传的修改，请再次回传后归还。",
                    ));
                }
                self.api(
                    server,
                    "POST",
                    &format!("{path}/complete"),
                    Some(
                        json!({"summary":text(params,"summary")?,"importId":state.help_import_id}),
                    ),
                    true,
                )
                .await
            }
            _ => Err(fail("UNKNOWN_METHOD", "未知协助操作。")),
        }
    }
}
