//! Local-owner Gear Zero publishing. Secrets and file bytes stay in the daemon.
mod admission;
mod arcade;
#[cfg(test)]
mod arcade_tests;
mod assistance;
mod bundle;
#[cfg(test)]
mod bundle_tests;
mod cloud_merge;
mod download;
#[cfg(test)]
mod download_tests;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
mod godot_fonts;
pub(crate) mod ignore;
#[cfg(test)]
mod ignore_tests;
mod presentation;
mod progress;
#[cfg(test)]
mod progress_tests;
mod project;
mod push;
#[cfg(test)]
mod push_tests;
mod scope;
mod screenshot;
#[cfg(test)]
mod screenshot_tests;
pub(crate) mod source;
mod source_plan;
#[cfg(test)]
mod source_tests;
#[cfg(test)]
mod tests;
mod workflow;

use crate::asset_studio::StudioAuthorizer;
use cadre_archive::{HttpRequest, HttpTransport};
use cadre_fs::{is_relay_connection, requester_of, FsAccess, ReplyContext};
use cadre_protocol::generated::{PluginCall, Role};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};
pub type Error = crate::asset_studio::StudioError;
pub type Result<T> = std::result::Result<T, Error>;
pub const PLUGIN_ID: &str = "cadre.gear-zero-sync";
pub const HELP_PLUGIN_ID: &str = "cadre.gear-zero-help";
pub const METHODS: &[&str] = &[
    "help.list",
    "help.detail",
    "help.claim",
    "help.profile",
    "help.release",
    "help.complete",
    "help.messages",
    "help.message",
    "help.attachment",
    "help.download",
    "help.forget",
    "help.project",
    "help.resume",
    "help.recover",
    "status",
    "games.list",
    "games.get",
    "cover.upload",
    "presentation.localize",
    "auth.start",
    "auth.poll",
    "auth.logout",
    "project.inspect",
    "project.excludedStats",
    "project.directories",
    "project.configure",
    "project.bind",
    "scope.confirm",
    "project.unbind",
    "task.start",
    "task.poll",
    "task.cancel",
    "conflict.read",
    "conflict.resolve",
    "recover",
    "merge.apply",
    "merge.undo",
    "arcade.inspect",
    "arcade.prepare",
    "arcade.commit",
    "open.room",
    "open.play",
];
pub fn fail(code: &str, message: &str) -> Error {
    Error::new(code, message)
}
fn text<'a>(params: &'a Value, key: &str) -> Result<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty() && v.len() <= 4096)
        .ok_or_else(|| fail("INVALID_PARAMS", "请求参数无效。"))
}
fn cover_content(params: &Value) -> Result<&str> {
    params
        .get("contentBase64")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty() && v.len() <= 11_184_812)
        .ok_or_else(|| fail("COVER", "请选择不超过 8 MiB 的 PNG、JPEG 或 WebP 图片。"))
}
pub fn save<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    std::fs::create_dir_all(path.parent().unwrap()).map_err(project::io)?;
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let data = serde_json::to_vec(value).map_err(|_| fail("STATE_WRITE", "无法保存同步状态。"))?;
    // Removed on either failure, so a full disk or a failed rename leaves no `<stem>.<uuid>.tmp`
    // behind (#755). The start-time sweep retires one a crash leaves, once it is an hour old.
    let written = std::fs::write(&temp, data).and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written.map_err(project::io)
}
pub fn load<T: DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_slice(&std::fs::read(path).map_err(project::io)?)
        .map_err(|_| fail("STATE_READ", "同步状态损坏；原项目未更改。"))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSyncResult {
    pub operation_id: String,
    pub action: String,
    pub path: PathBuf,
    pub head: Option<String>,
    pub completed_at: u64,
    pub changes: project::LocalChanges,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    #[serde(default)]
    pub source_plan: Option<source_plan::Review>,
    #[serde(default)]
    pub cloud_merge: Option<cloud_merge::Review>,
    #[serde(default)]
    pub language_check: Option<LanguageCheck>,
    #[serde(default)]
    pub content: Option<presentation::Content>,
    #[serde(default)]
    pub cover: presentation::Cover,
    #[serde(default)]
    pub publication: Option<Value>,
    #[serde(default)]
    pub publication_choices: bool,
    #[serde(default)]
    pub screenshot: Option<screenshot::ScreenshotState>,
    #[serde(default)]
    pub frozen_upload: bool,
    #[serde(default)]
    pub upload_conflict: bool,
    pub project_id: String,
    pub build: project::Build,
    pub title: String,
    #[serde(default)]
    pub title_hint: String,
    #[serde(default)]
    pub presentation: Option<presentation::Presentation>,
    pub configured: bool,
    pub server: String,
    pub account_id: Option<String>,
    pub binding: Option<Value>,
    pub head: Option<String>,
    #[serde(default)]
    pub last_push: Option<Value>,
    #[serde(default)]
    pub local_sync_result: Option<LocalSyncResult>,
    pub phase: String,
    pub error: Option<String>,
    pub log: Vec<String>,
    pub operation: Option<String>,
    pub action: String,
    pub server_job: Option<String>,
    pub cloud_head: Option<String>,
    pub conflicts: Vec<String>,
    #[serde(default)]
    pub base_snapshot: Option<String>,
    #[serde(default)]
    pub source_paths: std::collections::BTreeSet<String>,
    #[serde(default)]
    pub progress: Option<progress::CloudProgress>,
    #[serde(default)]
    pub upload_progress: Option<progress::FileProgress>,
    #[serde(default)]
    pub upload_updated_at: Option<u64>,
    #[serde(default)]
    pub download_progress: Option<progress::FileProgress>,
    #[serde(default)]
    pub download_updated_at: Option<u64>,
    #[serde(default)]
    pub server_status: Option<String>,
    #[serde(default)]
    pub last_checked_at: Option<u64>,
    #[serde(default)]
    pub phase_started_at: Option<u64>,
    #[serde(default)]
    pub source_request: Option<source::SourceRequest>,
    #[serde(default)]
    pub connection_error: Option<String>,
    #[serde(default)]
    pub query_failures: usize,
    #[serde(default)]
    pub next_query_at: Option<u64>,
    #[serde(default)]
    pub local_apply_status: Option<String>,
    #[serde(default)]
    pub recovery_required: bool,
    #[serde(default)]
    pub help_import_id: Option<String>,
    #[serde(default)]
    pub ignore_supported: bool,
    #[serde(default)]
    pub empty_directory_download: bool,
    #[serde(default)]
    pub scope: Option<scope::Scope>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageCheck {
    pub operation_id: String,
    pub read: bool,
    pub error: Option<String>,
    #[serde(default)]
    pub entry: Option<String>,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub extra_entry_exists: bool,
    #[serde(default)]
    pub rendition: bool,
}
impl State {
    fn new(root: &Path, server: String) -> Self {
        let kind = if root.join("project.godot").is_file() {
            "godot"
        } else if root.join("pnpm-lock.yaml").is_file() {
            "pnpm"
        } else if root.join("package.json").is_file() {
            "npm"
        } else {
            "static"
        };
        let presentation = presentation::detect(root);
        Self {
            project_id: uuid::Uuid::new_v4().simple().to_string(),
            build: project::Build {
                kind: kind.into(),
                output_dir: if kind == "static" {
                    "."
                } else if kind == "godot" {
                    "build"
                } else {
                    "dist"
                }
                .into(),
            },
            title: presentation.title.clone(),
            title_hint: root
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .chars()
                .take(40)
                .collect(),
            presentation: Some(presentation),
            content: None,
            cover: Default::default(),
            publication: None,
            publication_choices: false,
            configured: false,
            server,
            account_id: None,
            binding: None,
            head: None,
            last_push: None,
            local_sync_result: None,
            language_check: None,
            screenshot: None,
            frozen_upload: false,
            upload_conflict: false,
            cloud_merge: None,
            source_plan: None,
            phase: "idle".into(),
            error: None,
            log: vec![],
            operation: None,
            action: "upload".into(),
            server_job: None,
            help_import_id: None,
            cloud_head: None,
            conflicts: vec![],
            base_snapshot: None,
            source_paths: Default::default(),
            progress: None,
            upload_progress: None,
            upload_updated_at: None,
            download_progress: None,
            download_updated_at: None,
            server_status: None,
            last_checked_at: None,
            phase_started_at: None,
            source_request: None,
            connection_error: None,
            query_failures: 0,
            next_query_at: None,
            local_apply_status: None,
            recovery_required: false,
            ignore_supported: false,
            empty_directory_download: false,
            scope: None,
        }
    }
}

#[derive(Clone)]
pub struct Router(Arc<Inner>);
struct Inner {
    #[cfg(test)]
    fail_language_probe: bool,
    #[cfg(test)]
    #[allow(clippy::type_complexity)] // read in place; an alias would name a one-use type
    capture_result: Arc<Mutex<Option<std::result::Result<Vec<u8>, String>>>>,
    arcade: Mutex<HashMap<PathBuf, arcade::Pending>>,
    plugin_id: &'static str,
    authorizer: Arc<StudioAuthorizer>,
    state_dir: PathBuf,
    enabled: AtomicBool,
    generation: AtomicU64,
    #[allow(clippy::type_complexity)] // read in place; an alias would name a one-use type
    tasks: Arc<Mutex<HashMap<PathBuf, (String, tokio::task::AbortHandle, &'static str)>>>,
    auth_lock: Arc<tokio::sync::Mutex<()>>,
    locks: Arc<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>>,
    http: Arc<dyn HttpTransport>,
}

impl Router {
    pub fn assets_router(&self) -> crate::gear_zero_assets::Router {
        let mut client = self.client();
        client.plugin_id = crate::gear_zero_assets::PLUGIN_ID;
        crate::gear_zero_assets::Router::new(
            self.0.authorizer.clone(),
            client,
            self.0.auth_lock.clone(),
        )
    }
    fn check_generation(&self, generation: u64) -> Result<()> {
        if !self.0.enabled.load(Ordering::SeqCst)
            || self.0.generation.load(Ordering::SeqCst) != generation
        {
            return Err(fail("PLUGIN_DISABLED", "插件已停用。"));
        }
        Ok(())
    }
    pub fn new(authorizer: StudioAuthorizer, state_dir: PathBuf) -> Self {
        Self(Arc::new(Inner {
            #[cfg(test)]
            fail_language_probe: false,
            #[cfg(test)]
            capture_result: Arc::new(Mutex::new(None)),
            arcade: Mutex::new(HashMap::new()),
            plugin_id: PLUGIN_ID,
            authorizer: Arc::new(authorizer),
            state_dir,
            enabled: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            tasks: Arc::new(Mutex::new(HashMap::new())),
            auth_lock: Arc::new(tokio::sync::Mutex::new(())),
            locks: Arc::new(Mutex::new(HashMap::new())),
            http: Arc::new(crate::http::DaemonHttpTransport::default()),
        }))
    }
    fn lock(&self, path: &Path) -> Arc<tokio::sync::Mutex<()>> {
        self.0
            .locks
            .lock()
            .unwrap()
            .entry(path.to_owned())
            .or_default()
            .clone()
    }
    fn client(&self) -> crate::gear_zero_api::Client {
        let router = self.clone();
        crate::gear_zero_api::Client {
            state_dir: self.0.state_dir.clone(),
            plugin_id: self.0.plugin_id,
            http: self.0.http.clone(),
            account_change_allowed: Arc::new(move |server| router.ensure_account_idle(server)),
        }
    }
    fn server_for(&self, params: &Value) -> Result<String> {
        self.client().server_for(params)
    }
    fn server(&self) -> Result<String> {
        self.client().server()
    }
    fn secret(&self, server: &str, kind: &str) -> Option<String> {
        self.client().secret(server, kind)
    }
    fn put_secret(&self, server: &str, kind: &str, value: Option<String>) -> Result<()> {
        self.client().put_secret(server, kind, value)
    }
    async fn bytes(
        &self,
        server: &str,
        method: &'static str,
        path: &str,
        body: Option<Vec<u8>>,
        json_body: bool,
        auth: bool,
    ) -> Result<Vec<u8>> {
        self.client()
            .bytes(server, method, path, body, json_body, auth)
            .await
    }
    async fn api(
        &self,
        server: &str,
        method: &'static str,
        path: &str,
        body: Option<Value>,
        auth: bool,
    ) -> Result<Value> {
        self.client().api(server, method, path, body, auth).await
    }
    fn active(&self, dir: &Path) -> bool {
        self.0
            .tasks
            .lock()
            .unwrap()
            .get(dir)
            .is_some_and(|(_, t, _)| !t.is_finished())
    }
    fn changing_account(&self, server: &str) -> Result<tokio::sync::MutexGuard<'_, ()>> {
        let guard = self
            .0
            .auth_lock
            .try_lock()
            .map_err(|_| fail("TASK_ACTIVE", "同步任务正在启动，请稍后重试。"))?;
        self.ensure_account_idle(server)?;
        Ok(guard)
    }
    fn ensure_account_idle(&self, server: &str) -> Result<()> {
        if self.0.tasks.lock().unwrap().iter().any(|(dir, (_, h, _))| {
            !h.is_finished()
                && load::<State>(&dir.join("state.json"))
                    .map_or(true, |state| state.server == server)
        }) {
            return Err(fail("TASK_ACTIVE", "请先停止同步任务，再切换账号。"));
        }
        Ok(())
    }
    fn dir(&self, root: &Path, server: &str) -> PathBuf {
        self.0.state_dir.join(PLUGIN_ID).join(project::digest(
            format!("{server}\n{}", root.display()).as_bytes(),
        ))
    }
    fn state(&self, root: &Path, dir: &Path, server: &str) -> Result<State> {
        let path = dir.join("state.json");
        if path.exists() {
            let mut state: State = load(&path)?;
            state.frozen_upload = matches!(state.action.as_str(), "push" | "upload")
                && !matches!(
                    state.phase.as_str(),
                    "idle" | "ready" | "cancelled" | "conflicts"
                )
                && operation_dir(dir, &state).is_ok_and(|op| {
                    if matches!(state.server_status.as_deref(), Some("failed" | "cancelled"))
                        && load::<Value>(&op.join("manifest.json"))
                            .is_ok_and(|m| m["mode"] == "source")
                    {
                        return false;
                    }
                    op.join("manifest.json").exists()
                        || op.join("frozen-source.json").exists()
                        || state.action == "upload" && op.join("prepared.json").exists()
                });
            Ok(state)
        } else {
            let state = State::new(root, server.into());
            save(&path, &state)?;
            Ok(state)
        }
    }
    async fn answer(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        generation: u64,
    ) -> Result<Value> {
        if !self.0.enabled.load(Ordering::SeqCst)
            || self.0.generation.load(Ordering::SeqCst) != generation
        {
            return Err(fail("PLUGIN_DISABLED", "插件已停用。"));
        }
        if is_relay_connection(ctx.connection_id()) || !cfg!(any(target_os = "macos", windows)) {
            return Err(fail("LOCAL_MAC_REQUIRED", "首版仅支持本机桌面连接。"));
        }
        self.authorize_method(call)?;
        if self.0.authorizer.role_of(&requester_of(ctx)) != Some(Role::Owner) {
            return Err(fail("OWNER_REQUIRED", "只有本机 owner 可以同步项目。"));
        }
        let params = call.params.clone().unwrap_or_else(|| json!({}));
        let server = self.server_for(&params)?;
        if call.method.starts_with("help.") {
            return self
                .help_call(call, ctx, generation, &server, &params)
                .await;
        }
        match call.method.as_str() {
            "cover.upload" => {
                let _guard = self
                    .0
                    .auth_lock
                    .try_lock()
                    .map_err(|_| fail("TASK_ACTIVE", "请稍后重试。"))?;
                let game = text(&params, "gameId")?;
                let version = text(&params, "versionId")?;
                for id in [game, version] {
                    if id.is_empty()
                        || id.len() > 100
                        || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    {
                        return Err(fail("GAME_ID", "无效的云端游戏或版本。"));
                    }
                }
                let content = cover_content(&params)?;
                if !params
                    .get("expectedCoverId")
                    .is_some_and(|v| v.is_null() || v.as_str().is_some_and(|s| s.len() <= 100))
                {
                    return Err(fail("COVER", "请先刷新当前封面。"));
                }
                self.check_generation(generation)?;
                let expected_account = text(&params, "expectedAccountId")?;
                let account = self.api(&server, "GET", "/me", None, true).await?;
                if account["id"].as_str() != Some(expected_account) {
                    return Err(fail(
                        "ACCOUNT_CHANGED",
                        "账号已变化，请重新连接并选择图片。",
                    ));
                }
                self.check_generation(generation)?;
                return self.api(&server, "PUT", &format!("/games/{game}/cover"), Some(json!({
                    "versionId": version, "expectedCoverId": params["expectedCoverId"], "contentBase64": content
                })), true).await;
            }
            "games.get" => {
                let game = text(&params, "gameId")?;
                if game.is_empty() || !game.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                {
                    return Err(fail("GAME_ID", "无效的云端游戏。"));
                }
                let mut path = format!("/games/{game}?coverPreview=true");
                if let Some(version) = params["versionId"].as_str() {
                    if !version
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    {
                        return Err(fail("VERSION_ID", "无效的云端版本。"));
                    }
                    path.push_str(&format!("&versionId={version}"));
                }
                return self.api(&server, "GET", &path, None, true).await;
            }
            "presentation.localize" => {
                return self
                    .localize_presentation(&server, &params, generation)
                    .await
            }
            "status" => {
                let account = if self.secret(&server, "token").is_some() {
                    self.api(&server, "GET", "/me", None, true).await?
                } else {
                    Value::Null
                };
                return Ok(
                    json!({"server":server,"connected":!account.is_null(),"name":account["name"],"accountId":account["id"],
                           "canAssistRooms":account["canAssistRooms"],"capabilities":account["capabilities"],"sourcePush":account["capabilities"]["sourcePush"],"playableUpload":account["capabilities"]["sourcePush"] == true,"environmentSelection":true,"sourceMerge":self.0.plugin_id == PLUGIN_ID,"emptyDirectoryDownload":self.0.plugin_id == PLUGIN_ID}),
                );
            }
            "games.list" => {
                let games = self.api(&server, "GET", "/games", None, true).await?;
                self.check_generation(generation)?;
                return Ok(
                    json!({"server":server,"accountId":games["accountId"],"items":games["items"]}),
                );
            }
            "auth.start" => {
                let client = self.client();
                let result = client.start_login(&server).await?;
                self.check_generation(generation)?;
                return client.save_login(&server, &result);
            }
            "auth.poll" => {
                let result = self.client().poll_login(&server).await?;
                self.check_generation(generation)?;
                if result["status"] == "approved" {
                    let _auth = self.changing_account(&server)?;
                    self.client().accept_login(&server, &result)?;
                    return self.api(&server, "GET", "/me", None, true).await;
                }
                return Ok(json!({"status":"pending"}));
            }
            "auth.logout" => {
                let _auth = self.changing_account(&server)?;
                self.api(&server, "DELETE", "/me", None, true).await?;
                self.put_secret(&server, "token", None)?;
                return Ok(json!({"connected":false}));
            }
            _ => {}
        }
        let workspace = self
            .0
            .authorizer
            .resolve_context(&call.context, &requester_of(ctx), FsAccess::Write)
            .await?;
        self.check_generation(generation)?;
        if call.method == "project.directories" {
            let path = text(&params, "path")?;
            let mut directories = project::directories(Path::new(&workspace.root), path)?;
            let truncated = directories.len() > 1000;
            directories.truncate(1000);
            return Ok(
                json!({"path":path,"directories":directories,"truncated":truncated,"workspaceName":Path::new(&workspace.root).file_name().map(|s| s.to_string_lossy())}),
            );
        }
        if call.method == "task.start" && params["action"] == "download" {
            if self.0.plugin_id != PLUGIN_ID || !params["helpRequestId"].is_null() {
                return Err(fail("HELP_PLUGIN_REQUIRED", "接单下载必须从接单大厅开始。"));
            }
            return self
                .start_download(Path::new(&workspace.root), &server, &params, generation)
                .await;
        }
        let relative = params.get("project").and_then(Value::as_str).unwrap_or(".");
        let root = project::contained(Path::new(&workspace.root), relative)?;
        if !root.is_dir() {
            return Err(fail("INVALID_PATH", "请选择项目目录。"));
        }
        let dir = self.dir(&root, &server);
        if call.method.starts_with("arcade.") {
            return self
                .arcade_call(&root, &dir, &server, &call.method, &params, generation)
                .await;
        }
        self.authorize_project(&self.state(&root, &dir, &server)?, &call.method)?;
        if call.method == "task.poll" {
            let mut state = self.state(&root, &dir, &server)?;
            if self.0.plugin_id == PLUGIN_ID
                && state
                    .binding
                    .as_ref()
                    .is_some_and(|b| b["helpRequestId"].is_string())
            {
                return Ok(
                    json!({"state":state,"path":root,"active":self.active(&dir),"environmentSelection":true}),
                );
            }
            if !self.active(&dir) && state.server_job.is_some() {
                let lock = self.lock(&dir);
                if let Ok(_guard) = lock.try_lock() {
                    state = self.state(&root, &dir, &server)?;
                    if !self.active(&dir) && state.server_job.is_some() {
                        self.poll_import(&dir, &mut state).await?;
                        if state.action == "push" && state.server_status.as_deref() == Some("ready")
                        {
                            self.finish_push(&dir, &mut state)?;
                        }
                    }
                };
            }
            state.recovery_required = cloud_merge::pending(&dir, &state)
                || state.operation.is_some()
                    && operation_dir(&dir, &state)?.join("apply.json").exists();
            return Ok(
                json!({"state":state,"path":root,"active":self.active(&dir),"environmentSelection":true}),
            );
        }
        if call.method == "task.cancel" {
            let state = self.cancel_sync_task(&root, &dir, &server).await?;
            return Ok(json!({"state":state}));
        }
        if self.active(&dir) {
            return Err(fail("TASK_ACTIVE", "当前项目已有同步任务。"));
        }
        let lock = self.lock(&dir);
        let _guard = lock.lock().await;
        self.check_generation(generation)?;
        if self.active(&dir) {
            return Err(fail("TASK_ACTIVE", "当前项目已有同步任务。"));
        }
        let mut state = self.state(&root, &dir, &server)?;
        self.authorize_project(&state, &call.method)?;
        if self.0.plugin_id == HELP_PLUGIN_ID
            && params["expectedHelpRequestId"].is_string()
            && (state.binding.as_ref().map(|b| &b["helpRequestId"])
                != Some(&params["expectedHelpRequestId"])
                || state.account_id.as_deref() != params["expectedAccountId"].as_str())
        {
            return Err(fail(
                "HELP_LOCAL_UNAVAILABLE",
                "本地项目已关联到其他任务或账号，请重新打开当前任务。",
            ));
        }
        if matches!(state.phase.as_str(), "scope" | "source-plan")
            && matches!(call.method.as_str(), "project.configure" | "project.unbind")
        {
            return Err(fail(
                "SCOPE_PENDING",
                "请先确认当前范围，或取消本轮同步后再修改项目配置。",
            ));
        }
        if (matches!(
            call.method.as_str(),
            "project.configure" | "project.unbind" | "project.bind"
        ) || call.method == "task.start"
            && matches!(
                params["action"].as_str(),
                Some("upload" | "push" | "pull" | "merge")
            ))
            && state.frozen_upload
        {
            return Err(fail("TASK_PENDING", "本轮已固定源码、构建和上传配置。请重试当前任务；上传新修改或更改配置前，请先取消本轮任务。"));
        }
        if call.method == "scope.confirm" && state.phase == "source-plan" {
            return source_plan::confirm(&root, &dir, &mut state, &params);
        }
        if call.method == "scope.confirm" {
            if !params["choice"].is_null() {
                return self.spawn_task(
                    root,
                    dir,
                    state,
                    generation,
                    SyncTask::ScopeReview(params),
                );
            }
            return self.confirm_scope(&root, &dir, &mut state, &params).await;
        }
        if call.method == "project.excludedStats" {
            return ignore::stats(
                &root,
                &ignore::Rules::read_for(&root, &state.build, &state.source_paths)?,
                &state.build,
                &state.source_paths,
            );
        }
        if call.method == "project.inspect" {
            if state.server_job.is_none()
                && matches!(state.phase.as_str(), "idle" | "ready" | "cancelled")
            {
                let detected = presentation::detect(&root);
                if !state.configured && state.title.is_empty() {
                    state.title = detected.title.clone();
                    state.presentation = Some(detected.clone());
                }
                if let Some(value) = &mut state.presentation {
                    value.detected_from = if value.title == detected.title {
                        detected.detected_from
                    } else {
                        None
                    };
                    value.supported_languages = detected.supported_languages;
                } else {
                    let mut value = detected;
                    if !state.title.is_empty() && value.title != state.title {
                        value.rename(state.title.clone());
                    }
                    state.title = value.title.clone();
                    state.presentation = Some(value);
                }
                save(&dir.join("state.json"), &state)?;
            }
            let rules = match ignore::require_upload(&root)
                .and_then(|_| ignore::Rules::read_for(&root, &state.build, &state.source_paths))
            {
                Ok(rules) => rules,
                Err(error) => {
                    return Ok(
                        json!({"state":state,"uploadBlocker":{"code":error.code,"message":error.message}}),
                    )
                }
            };
            let source_plan = source_plan::inspect(&root, &state, &rules)?;
            let files: Vec<project::File> = source_plan
                .taken
                .iter()
                .map(|f| project::File {
                    path: f.path.clone(),
                    size: f.bytes,
                    sha256: String::new(),
                    mode: "100644".into(),
                })
                .collect();
            let base = dir.join(state.base_snapshot.as_deref().unwrap_or("base"));
            let changed = if source_plan.held_back.is_empty() && source_plan.over.is_none() {
                let current = project::scan_scoped_strict(
                    &root,
                    &state.build,
                    false,
                    &state.source_paths,
                    &rules,
                )?;
                let previous = if base.exists() {
                    project::scan_scoped_strict(
                        &base,
                        &state.build,
                        false,
                        &state.source_paths,
                        &rules,
                    )?
                } else {
                    vec![]
                };
                Some(
                    current.iter().filter(|f| !previous.contains(f)).count()
                        + previous
                            .iter()
                            .filter(|f| !current.iter().any(|n| n.path == f.path))
                            .count(),
                )
            } else {
                // A plan with held-back/over-limit files is metadata only.
                None
            };
            let cloud = if let Some(binding) = &state.binding {
                let mut route =
                    assistance::route(binding, &format!("/games/{}", text(binding, "gameId")?));
                if !binding["helpRequestId"].is_string() {
                    if let Some(version) = state
                        .last_push
                        .as_ref()
                        .and_then(|receipt| receipt["versionId"].as_str())
                    {
                        if !version.is_empty()
                            && version
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                        {
                            route.push_str(&format!("?versionId={version}"));
                        }
                    }
                }
                self.api(&server, "GET", &route, None, true).await?
            } else {
                Value::Null
            };
            state.publication = cloud.get("publication").cloned();
            if let Some(binding) = state.binding.as_mut() {
                if cloud["title"].is_string() && binding["title"] != cloud["title"] {
                    binding["title"] = cloud["title"].clone();
                }
            }
            save(&dir.join("state.json"), &state)?;
            return Ok(
                json!({"state":state,"path":root,"workspaceName":Path::new(&workspace.root).file_name().map(|s| s.to_string_lossy()),"files":files,"sourcePlan":source_plan,"gitignores":rules.files,"uploadBlocker":source_plan::blocker(&source_plan),"localChanges":changed,"cloudChanged":cloud["head"].as_str()!=state.head.as_deref()}),
            );
        }
        if matches!(call.method.as_str(), "project.configure" | "project.unbind")
            && state.operation.is_some()
            && operation_dir(&dir, &state)?.join("apply.json").exists()
        {
            return Err(fail("RECOVERY_REQUIRED", "请先恢复上次未完成的本地写回。"));
        }
        if call.method == "project.configure" {
            if state.action == "download" && state.head.is_none() {
                return Err(fail("DOWNLOAD_PENDING", "请先完成下载，再确认构建配置。"));
            }
            if state.server_job.is_some()
                && !matches!(
                    state.server_status.as_deref(),
                    Some("failed" | "cancelled" | "ready")
                )
            {
                return Err(fail("TASK_PENDING", "请先完成或取消上次上传。"));
            }
            if self.0.plugin_id == HELP_PLUGIN_ID {
                state.build = serde_json::from_value(params["build"].clone())
                    .map_err(|_| fail("BUILD_CONFIG", "构建配置无效。"))?;
                project::check_build(&state.build)?;
            }
            // A linked personal game's name is owned by the cloud, not these settings.
            if self.0.plugin_id != PLUGIN_ID || state.binding.is_none() {
                state.title = text(&params, "title")?.chars().take(40).collect();
                if !params["presentation"].is_null() {
                    let mut value: presentation::Presentation =
                        serde_json::from_value(params["presentation"].clone())
                            .map_err(|_| fail("PRESENTATION", "游戏介绍配置无效。"))?;
                    value.validate()?;
                    if let Some(previous) = &state.presentation {
                        value.supported_languages = previous.supported_languages.clone();
                        value.detected_from = if value.title == previous.title {
                            previous.detected_from.clone()
                        } else {
                            None
                        };
                    }
                    state.title = value.title.clone();
                    state.presentation = Some(value);
                } else {
                    let mut value = state
                        .presentation
                        .clone()
                        .unwrap_or_else(|| presentation::detect(&root));
                    if value.title != state.title {
                        value.rename(state.title.clone());
                    }
                    value.validate()?;
                    state.presentation = Some(value);
                }
            }
            if let Some(value) = params.get("cover") {
                let cover: presentation::Cover = serde_json::from_value(value.clone())
                    .map_err(|_| fail("COVER", "封面选项无效。"))?;
                cover.validate()?;
                state.cover = cover;
            }
            if let Some(value) = params.get("content") {
                let content: presentation::Content = serde_json::from_value(value.clone())
                    .map_err(|_| fail("LANGUAGE", "内容语言配置无效。"))?;
                content.validate()?;
                state.content = Some(content);
            }
            state.configured = true;
            save(&dir.join("state.json"), &state)?;
            let rules = match ignore::require_upload(&root)
                .and_then(|_| ignore::Rules::read_for(&root, &state.build, &state.source_paths))
            {
                Ok(rules) => rules,
                Err(error) => {
                    return Ok(
                        json!({"state":state,"uploadBlocker":{"code":error.code,"message":error.message}}),
                    )
                }
            };
            let source_plan = source_plan::inspect(&root, &state, &rules)?;
            return Ok(
                json!({"state":state,"files":source_plan.taken.iter().map(|f|json!({"path":f.path,"size":f.bytes})).collect::<Vec<_>>(),"sourcePlan":source_plan,"gitignores":rules.files,"uploadBlocker":source_plan::blocker(&source_plan)}),
            );
        }
        if call.method == "project.bind" {
            if state.binding.is_some() {
                return Err(fail(
                    "ALREADY_BOUND",
                    "当前目录已经关联 Gear Zero 游戏，请先解除绑定。",
                ));
            }
            let game = text(&params, "gameId")?;
            let binding = self
                .api(&server, "GET", &format!("/games/{game}"), None, true)
                .await?;
            if binding["gameId"] != game {
                return Err(fail(
                    "SOURCE_RESPONSE",
                    "服务器返回了不同的游戏，请刷新后重试。",
                ));
            }
            if !matches!(binding["role"].as_str(), Some("owner" | "editor")) {
                return Err(fail(
                    "EDITOR_REQUIRED",
                    "需要该游戏的 Owner 或 Editor 权限。",
                ));
            }
            if binding["busy"] == true {
                return Err(fail("GAME_BUSY", "云端正在构建或导入，请稍后重试。"));
            }
            state.binding = Some(binding);
            state.head = state
                .binding
                .as_ref()
                .and_then(|b| b["head"].as_str())
                .map(str::to_owned);
            save(&dir.join("state.json"), &state)?;
            return Ok(json!({"state":state}));
        }
        if call.method == "project.unbind" {
            if state.server_job.is_some()
                && !matches!(
                    state.server_status.as_deref(),
                    Some("failed" | "cancelled" | "ready")
                )
            {
                return Err(fail("TASK_PENDING", "请先完成或取消上次上传。"));
            }
            state = State::new(&root, server);
            save(&dir.join("state.json"), &state)?;
            return Ok(json!({"state":state}));
        }
        if call.method == "recover" {
            let root_lock = self.lock(&root);
            let _root_guard = root_lock.lock().await;
            let op = operation_dir(&dir, &state)?;
            if cloud_merge::recover(&root, &dir, &mut state)? {
                return Ok(json!({"recovered":true,"state":state}));
            }
            project::recover(&root, &op.join("local"), &op)?;
            state.recovery_required = false;
            state.local_apply_status = (state.action == "upload"
                && state.server_status.as_deref() == Some("ready"))
            .then(|| "pending".into());
            state.error = None;
            save(&dir.join("state.json"), &state)?;
            return Ok(json!({"recovered":true,"state":state}));
        }
        if matches!(call.method.as_str(), "conflict.read" | "conflict.resolve") {
            let path = text(&params, "path")?;
            project::safe(path)?;
            if !state.conflicts.iter().any(|p| p == path) {
                return Err(fail("CONFLICT_NOT_FOUND", "此文件没有待解决冲突。"));
            }
            let op = operation_dir(&dir, &state)?;
            if call.method == "conflict.read" {
                let value = |name: &str| {
                    let file = if state.action == "merge" {
                        cloud_merge::snapshot_path(&op, name, path)
                    } else {
                        op.join(name).join(path)
                    };
                    let data = std::fs::metadata(&file)
                        .ok()
                        .filter(|meta| meta.len() <= 1024 * 1024)
                        .and_then(|_| std::fs::read(file).ok());
                    data.and_then(|d| {
                        if d.len() <= 1024 * 1024 && !d.contains(&0) {
                            String::from_utf8(d).ok()
                        } else {
                            None
                        }
                    })
                };
                return Ok(
                    json!({"local":value("local"),"cloud":value("cloud"),"merged":value("merged")}),
                );
            }
            let target = op.join("merged").join(path);
            let choice = text(&params, "choice")?;
            if matches!(choice, "local" | "cloud") {
                let rules = state
                    .scope
                    .as_ref()
                    .map(|s| s.rules.clone())
                    .unwrap_or(ignore::Rules::read(&op.join("merged"))?);
                if state.action == "merge" {
                    cloud_merge::choose(&dir, &state, path, choice)?;
                } else {
                    project::choose_tree_scoped(
                        &op.join("merged"),
                        &op.join(choice),
                        path,
                        &state.build,
                        &state.source_paths,
                        &rules,
                    )?;
                }
                state
                    .conflicts
                    .retain(|p| p != path && !p.starts_with(&format!("{path}/")));
                cloud_merge::refresh(&dir, &mut state)?;
                save(&dir.join("state.json"), &state)?;
                return Ok(json!({"state":state}));
            }
            if state.action == "merge"
                && params["choice"] == "manual"
                && params["content"].as_str().is_some_and(|text| {
                    text.lines().any(|line| {
                        line.starts_with("<<<<<<< ")
                            || line == "======="
                            || line.starts_with(">>>>>>> ")
                            || line.starts_with("||||||| ")
                    })
                })
            {
                return Err(fail(
                    "CONFLICT_MARKERS",
                    "Remove conflict markers before accepting manual content.",
                ));
            }
            let content = match text(&params, "choice")? {
                "delete" => None,
                "manual" => Some(
                    params["content"]
                        .as_str()
                        .filter(|s| s.len() <= 1024 * 1024)
                        .ok_or_else(|| fail("CONFLICT_TEXT", "手动内容限制为 1 MiB 文本。"))?
                        .as_bytes()
                        .to_vec(),
                ),
                _ => {
                    return Err(fail(
                        "CONFLICT_CHOICE",
                        "请选择本地、云端、删除或手动编辑。",
                    ));
                }
            };
            project::remove_merged_path(&op.join("merged"), path)?;
            if let Some(data) = content {
                std::fs::create_dir_all(target.parent().unwrap()).map_err(project::io)?;
                std::fs::write(target, data).map_err(project::io)?;
            } else if target.exists() {
                std::fs::remove_file(target).map_err(project::io)?;
            }
            state
                .conflicts
                .retain(|p| p != path && !p.starts_with(&format!("{path}/")));
            project::clear_conflict_artifacts(&op.join("merged"), path)?;
            cloud_merge::refresh(&dir, &mut state)?;
            save(&dir.join("state.json"), &state)?;
            return Ok(json!({"state":state}));
        }
        let _auth = self.0.auth_lock.lock().await;
        let account = self.api(&server, "GET", "/me", None, true).await?;
        self.check_generation(generation)?;
        let account_id = text(&account, "id")?;
        if state
            .account_id
            .as_deref()
            .is_some_and(|id| id != account_id)
        {
            return Err(fail(
                "ACCOUNT_CHANGED",
                "此项目绑定另一账号，请切回账号或解除绑定。",
            ));
        }
        state.account_id = Some(account_id.into());
        if matches!(call.method.as_str(), "merge.apply" | "merge.undo") {
            return self
                .finish_cloud_merge(
                    &root,
                    &dir,
                    &mut state,
                    &params,
                    call.method == "merge.undo",
                )
                .await;
        }
        if matches!(call.method.as_str(), "open.room" | "open.play") {
            let binding = state
                .binding
                .as_ref()
                .ok_or_else(|| fail("UPLOAD_FIRST", "请先上传游戏。"))?;
            let publication;
            let path = if matches!(params["target"].as_str(), Some("preview" | "public"))
                && self.0.plugin_id == PLUGIN_ID
            {
                let mut route = format!("/games/{}", text(binding, "gameId")?);
                if let Some(version) = params["versionId"].as_str() {
                    if version.is_empty()
                        || !version
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    {
                        return Err(fail("VERSION_ID", "无效的云端版本。"));
                    }
                    route.push_str(&format!("?versionId={version}"));
                }
                publication = self.api(&server, "GET", &route, None, true).await?;
                text(
                    &publication["publication"],
                    if params["target"] == "public" {
                        "pageUrl"
                    } else {
                        "previewUrl"
                    },
                )?
            } else if call.method == "open.room" {
                text(binding, "roomPath")?
            } else {
                text(binding, "pageUrl")?
            };
            if !path.starts_with('/') || path.starts_with("//") || path.contains(['\\', '\r', '\n'])
            {
                return Err(fail("INVALID_URL", "无效游戏地址。"));
            }
            open(&format!("{server}{path}"))?;
            return Ok(json!({"opened":true}));
        }
        if call.method == "task.start" {
            if cloud_merge::pending(&dir, &state)
                || state.operation.is_some()
                    && operation_dir(&dir, &state)?.join("apply.json").exists()
            {
                return Err(fail(
                    "RECOVERY_REQUIRED",
                    "上次写回中断，请先恢复本地文件。",
                ));
            }
            let action = text(&params, "action")?;
            if action == "recapture" {
                if !matches!(state.action.as_str(), "push" | "upload")
                    || matches!(state.phase.as_str(), "ready" | "idle" | "cancelled")
                {
                    return Err(fail("SCREENSHOT_TASK", "没有可重新截图的上传任务。"));
                }
                return self.spawn_task(root, dir, state, generation, SyncTask::Recapture);
            }

            if matches!(state.phase.as_str(), "scope" | "source-plan") && action != "resume" {
                return Err(fail(
                    "SCOPE_PENDING",
                    "请确认当前同步范围，或取消后重新检查。",
                ));
            }
            if !state.configured
                && (matches!(action, "upload" | "push")
                    || action == "resume" && matches!(state.action.as_str(), "upload" | "push"))
            {
                return Err(fail("CONFIGURE_FIRST", "请先确认项目设置与源码清单。"));
            }
            if state.action == "download" && state.head.is_none() && action != "resume" {
                return Err(fail("DOWNLOAD_PENDING", "请继续或取消当前下载。"));
            }
            if !matches!(action, "upload" | "push" | "pull" | "merge" | "resume") {
                return Err(fail("ACTION", "请选择上传或拉取。"));
            }
            self.authorize_action(&state, action)?;
            if action == "merge" && params["expectedHead"].as_str() != state.head.as_deref() {
                return Err(fail(
                    "MERGE_REVIEW",
                    "The local source base changed. Refresh and review again.",
                ));
            }
            if matches!(action, "upload" | "push") {
                ignore::require_upload(&root)?;
            }
            if (matches!(action, "upload" | "push") && self.0.plugin_id == PLUGIN_ID
                || action == "resume" && state.action == "push")
                && account["capabilities"]["sourcePush"] != true
            {
                return Err(fail(
                    "SERVER_UPDATE_REQUIRED",
                    "当前服务尚不支持游戏同步，请更新服务端。",
                ));
            }
            if action == "resume"
                && (matches!(state.phase.as_str(), "ready" | "idle")
                    || (state.phase == "cancelled" && state.action != "download"))
            {
                return Err(fail(
                    "TASK_FINISHED",
                    "没有待继续的任务，请选择上传或拉取。",
                ));
            }
            if state.phase == "conflicts" && matches!(action, "upload" | "push" | "pull" | "merge")
            {
                // Legacy three-way conflict records remain on disk for recovery, but
                // a new explicit overwrite direction starts a fresh operation.
                state
                    .log
                    .push("旧冲突任务已保留；按新的覆盖方向重新开始".into());
                state.phase = "idle".into();
                state.operation = None;
                state.server_job = None;
                state.server_status = None;
                state.scope = None;
                state.local_apply_status = None;
                state.conflicts.clear();
            }
            if state.phase == "conflicts" && (action != "resume" || !state.conflicts.is_empty()) {
                return Err(fail("CONFLICTS", "先解决所有冲突，再继续。"));
            }
            if matches!(action, "upload" | "push")
                && matches!(state.server_status.as_deref(), Some("failed" | "cancelled"))
            {
                if let Some(job) = &state.server_job {
                    self.api(&server, "DELETE", &format!("/imports/{job}"), None, true)
                        .await?;
                }
                state.server_job = None;
            }
            // A ready import is immutable and cannot be cancelled. An explicit
            // new sync keeps the old common base for its next three-way merge.
            if state.server_status.as_deref() == Some("ready") && action != "resume" {
                state.server_job = None;
            }
            if state.server_job.is_some() && action != "resume" {
                return Err(fail(
                    "TASK_PENDING",
                    "请重试上次上传或取消，避免重复创建版本。",
                ));
            }
            if action != "resume" {
                // The protocol, like the scope and cloud head, belongs to this
                // operation. A service upgrade must not reinterpret an old manifest.
                state.ignore_supported = account["capabilities"]["sourceIgnoreVersion"] == 1;
                state.publication_choices = account["capabilities"]["publicationChoices"] == 1;
                state.operation = Some(uuid::Uuid::new_v4().simple().to_string());
                // Preserve the personal no-writeback workflow and legacy task identity.
                state.action = if action == "upload" && self.0.plugin_id == PLUGIN_ID {
                    "push"
                } else {
                    action
                }
                .into();
                state.source_plan = None;
                state.local_sync_result = None;
                state.language_check = None;
                state.screenshot = None;
                state.frozen_upload = false;
                state.upload_conflict = false;
                state.server_job = None;
                state.cloud_head = None;
                state.conflicts.clear();
                state.progress = None;
                state.upload_progress = None;
                state.upload_updated_at = None;
                state.download_progress = None;
                state.download_updated_at = None;
                state.server_status = None;
                state.last_checked_at = None;
                state.query_failures = 0;
                state.next_query_at = None;
                state.phase_started_at = Some(progress::now_ms());
                state.local_apply_status = None;
                state.scope = None;
                state.source_request = None;
            }
            state.error = None;
            state.connection_error = None;
            state.log.push("开始同步".into());
            save(&dir.join("state.json"), &state)?;
            return self.spawn_workflow(root, dir, state, action == "resume", generation);
        }
        Err(fail("UNKNOWN_METHOD", "未知操作。"))
    }

    fn spawn_workflow(
        &self,
        root: PathBuf,
        dir: PathBuf,
        state: State,
        resumed: bool,
        generation: u64,
    ) -> Result<Value> {
        self.spawn_task(root, dir, state, generation, SyncTask::Workflow { resumed })
    }

    fn spawn_task(
        &self,
        root: PathBuf,
        dir: PathBuf,
        mut state: State,
        generation: u64,
        work: SyncTask,
    ) -> Result<Value> {
        if let SyncTask::ScopeReview(params) = &work {
            scope::pending_scope(&state, params)?;
        }
        // A resumed worker must not display an abandoned request's start time.
        state.source_request = None;
        state.error = None;
        save(&dir.join("state.json"), &state)?;
        let task_id = state
            .operation
            .clone()
            .ok_or_else(|| fail("TASK_MISSING", "没有可继续的任务。"))?;
        let router = self.clone();
        let workdir = dir.clone();
        let reply = json!({"started":true,"taskId":task_id,"state":state,"active":true});
        // The per-project mutex also serializes cancellation and config edits.
        let task = tokio::spawn(async move {
            let lock = router.lock(&workdir);
            let _guard = lock.lock().await;
            let root_lock = router.lock(&root);
            let _root_guard = root_lock.lock().await;
            if router.check_generation(generation).is_err() {
                return;
            }
            let scope_review = matches!(work, SyncTask::ScopeReview(_));
            let result = match work {
                SyncTask::Recapture => router.recapture(&workdir, &mut state).await,
                SyncTask::Workflow { resumed } => {
                    router.workflow(&root, &workdir, &mut state, resumed).await
                }
                SyncTask::ScopeReview(params) => router
                    .confirm_scope(&root, &workdir, &mut state, &params)
                    .await
                    .map(|_| ()),
            };
            if let Err(error) = result {
                state.error = Some(error.message);
                if !scope_review {
                    state.phase = "interrupted".into();
                }
            }
            let _ = save(&workdir.join("state.json"), &state);
        });
        let mut tasks = self.0.tasks.lock().unwrap();
        if !self.0.enabled.load(Ordering::SeqCst)
            || self.0.generation.load(Ordering::SeqCst) != generation
        {
            task.abort();
            return Err(fail("PLUGIN_DISABLED", "插件已停用。"));
        }
        tasks.insert(dir, (task_id, task.abort_handle(), self.0.plugin_id));
        Ok(reply)
    }
}
fn operation_dir(dir: &Path, state: &State) -> Result<PathBuf> {
    let id = state
        .operation
        .as_deref()
        .ok_or_else(|| fail("TASK_MISSING", "没有可继续的任务。"))?;
    if !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(fail("STATE_READ", "任务标识无效。"));
    }
    Ok(dir.join(id))
}
fn open(url: &str) -> Result<()> {
    cadre_process::command("/usr/bin/open")
        .arg(url)
        .spawn()
        .map_err(project::io)?;
    Ok(())
}
impl crate::plugins::ServicePlugin for Router {
    fn generation(&self) -> u64 {
        self.0.generation.load(Ordering::SeqCst)
    }
    fn set_enabled(&self, enabled: bool) {
        if self.0.enabled.swap(enabled, Ordering::SeqCst) != enabled {
            self.0.generation.fetch_add(1, Ordering::SeqCst);
            if !enabled {
                self.0.arcade.lock().unwrap().clear();
                for (_, t, owner) in self.0.tasks.lock().unwrap().values() {
                    if *owner == self.0.plugin_id {
                        t.abort();
                    }
                }
            }
        }
    }
    fn handle_authorized(
        &self,
        call: PluginCall,
        ctx: Arc<dyn ReplyContext>,
        generation: u64,
    ) -> futures::future::BoxFuture<'static, ()> {
        let router = self.clone();
        Box::pin(async move {
            let result = router.answer(&call, ctx.as_ref(), generation).await;
            crate::asset_studio::router::reply(ctx.as_ref(), &call, result);
        })
    }
    fn refuse(&self, ctx: &dyn ReplyContext, call: &PluginCall, message: &str) {
        crate::asset_studio::router::reply_unroutable(ctx, call, message);
    }
}

// Rule choices can reveal additional cloud .gitignore files. They use the same
// cancellable task lifetime as synchronization; the final confirm stays local.
enum SyncTask {
    Recapture,
    Workflow { resumed: bool },
    ScopeReview(Value),
}
