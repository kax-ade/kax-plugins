//! Read the shared Gear Zero shelf; only an explicit import writes a project file.
use crate::{
    asset_studio::{router::DownloadStream, StudioAuthorizer, StudioError},
    gear_zero_api::{digest, Client},
    plugins::ServicePlugin,
};
use kax_fs::{is_relay_connection, requester_of, FsAccess, ReplyContext};
use kax_protocol::generated::{PluginCall, Role};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

#[path = "gear_zero_auto_routes.rs"]
mod auto_routes;
#[path = "gear_zero_generation.rs"]
mod generations;
#[path = "gear_zero_input_routes.rs"]
mod input_routes;
#[path = "gear_zero_purchases.rs"]
mod purchases;

pub const PLUGIN_ID: &str = "kax.gear-zero-assets";
const MAX_BYTES: usize = 32 * 1024 * 1024;
const CALL_TIMEOUT: Duration = Duration::from_secs(300);
type Result<T> = std::result::Result<T, StudioError>;
fn fail(code: &str, message: &str) -> StudioError {
    StudioError::new(code, message)
}
fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .ok_or_else(|| fail("INVALID_PARAMS", "Invalid request parameters."))
}

#[derive(Default, PartialEq)]
enum ImportPhase {
    #[default]
    Running,
    Committing,
    TimedOut,
}
// A timeout may cancel preparation, but must await an atomic write that has started.
async fn await_call<T>(
    future: impl std::future::Future<Output = Result<T>>,
    phase: Arc<Mutex<ImportPhase>>,
    duration: Duration,
) -> Result<T> {
    tokio::pin!(future);
    match tokio::time::timeout(duration, &mut future).await {
        Ok(result) => result,
        Err(_) => {
            let committing = {
                let mut phase = phase.lock().unwrap();
                if *phase == ImportPhase::Committing {
                    true
                } else {
                    *phase = ImportPhase::TimedOut;
                    false
                }
            };
            if committing {
                future.await
            } else {
                Err(fail(
                    "DOWNLOAD_TIMEOUT",
                    "The asset operation exceeded 300 seconds. Check your connection and retry.",
                ))
            }
        }
    }
}
fn begin_commit(phase: &Mutex<ImportPhase>) -> Result<()> {
    let mut phase = phase.lock().unwrap();
    if *phase == ImportPhase::TimedOut {
        return Err(fail("DOWNLOAD_TIMEOUT", "Import timed out. Please retry."));
    }
    *phase = ImportPhase::Committing;
    Ok(())
}

fn reveal_target(root: &Path, relative: &str) -> Result<std::path::PathBuf> {
    validate_path(relative)?;
    let root = root
        .canonicalize()
        .map_err(|e| fail("PROJECT_IO", &e.to_string()))?;
    let path = root
        .join(relative)
        .canonicalize()
        .map_err(|e| fail("REVEAL_FAILED", &e.to_string()))?;
    if !path.starts_with(&root) || !path.is_file() {
        return Err(fail(
            "INVALID_PATH",
            "Only files in the current project can be revealed.",
        ));
    }
    Ok(path)
}

struct Pending {
    owner: String,
    server: String,
    credential: String,
    view: u64,
    bytes: Vec<u8>,
    filename: String,
    mime: String,
    expires: Instant,
}
struct Inner {
    authorizer: Arc<StudioAuthorizer>,
    client: Client,
    auth_lock: Arc<tokio::sync::Mutex<()>>,
    enabled: AtomicBool,
    generation: AtomicU64,
    views: Mutex<HashMap<String, u64>>,
    next_view: AtomicU64,
    pending: Mutex<HashMap<String, Pending>>,
    purchases: purchases::Purchases,
    generations: generations::Generations,
    inputs: Option<Arc<crate::gear_zero_input::Controller>>,
    input_manager: Option<kax_daemon::SessionManager>,
    input_reviews: Mutex<HashMap<String, input_routes::Review>>,
    auto_reviews: Mutex<HashMap<String, auto_routes::Review>>,
    tripo_bus: Option<Arc<crate::BusClient>>,
    #[cfg(any(unix, windows))]
    builds: Option<crate::build_execution::router::Router>,
}
#[derive(Clone)]
pub struct Router(Arc<Inner>);
impl Router {
    pub(crate) fn new(
        authorizer: Arc<StudioAuthorizer>,
        client: Client,
        auth_lock: Arc<tokio::sync::Mutex<()>>,
    ) -> Self {
        Self(Arc::new(Inner {
            generations: generations::Generations::new(&client.state_dir),
            inputs: None,
            input_manager: None,
            input_reviews: Mutex::new(HashMap::new()),
            auto_reviews: Mutex::new(HashMap::new()),
            tripo_bus: None,
            #[cfg(any(unix, windows))]
            builds: None,
            authorizer,
            client,
            auth_lock,
            enabled: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            views: Mutex::new(HashMap::new()),
            next_view: AtomicU64::new(0),
            pending: Mutex::new(HashMap::new()),
            purchases: purchases::Purchases::default(),
        }))
    }
    #[allow(dead_code)]
    pub(crate) fn with_inputs(
        mut self,
        inputs: Arc<crate::gear_zero_input::Controller>,
        manager: kax_daemon::SessionManager,
    ) -> Self {
        let inner = Arc::get_mut(&mut self.0).expect("attach input funding before sharing assets");
        inner.generations.journal = inputs.journal.clone();
        inner.inputs = Some(inputs.clone());
        inner.input_manager = Some(manager);
        let weak = Arc::downgrade(&self.0);
        inputs.start(Arc::new(move |receipt| {
            weak.upgrade().is_some_and(|inner| {
                inner.enabled.load(Ordering::SeqCst)
                    && inner.generation.load(Ordering::SeqCst) == receipt.plugin_generation
                    && inner
                        .client
                        .secret(&receipt.scope.server, "token")
                        .is_some_and(|token| digest(token.as_bytes()) == receipt.authorization)
            })
        }));
        self
    }
    pub fn with_tripo_bus(mut self, bus: Arc<crate::BusClient>) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("attach Tripo bus before sharing assets")
            .tripo_bus = Some(bus);
        self
    }
    #[cfg(any(unix, windows))]
    pub fn with_builds(mut self, builds: crate::build_execution::router::Router) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("attach build funding before sharing assets")
            .builds = Some(builds);
        self
    }
    fn check(&self, generation: u64, owner: &str, view: u64) -> Result<()> {
        if !self.0.enabled.load(Ordering::SeqCst) || self.generation() != generation {
            return Err(fail("PLUGIN_DISABLED", "The plugin is disabled."));
        }
        if self.0.views.lock().unwrap().get(owner) != Some(&view) {
            return Err(fail(
                "REQUEST_CHANGED",
                "The environment or account changed. Please retry.",
            ));
        }
        Ok(())
    }
    async fn access(&self, server: &str, browse: bool) -> Result<Value> {
        let account = self
            .0
            .client
            .api(server, "GET", "/me?libraryPurchases=1", None, true)
            .await?;
        if account["capabilities"]["generatedAssets"]
            .as_u64()
            .unwrap_or(0)
            < 1
        {
            return Err(fail(
                "SERVER_UPDATE_REQUIRED",
                "This Gear Zero environment does not support the asset library yet. Update the server.",
            ));
        }
        if account["canBrowseGeneratedAssets"] != true
            && (browse || account["canGenerateAssets"] != true)
        {
            return Err(fail(
                "ASSET_ACCESS_REQUIRED",
                "This account does not have access to the requested asset operation.",
            ));
        }
        Ok(account)
    }
    async fn detail(&self, server: &str, id: &str) -> Result<Value> {
        let detail = self
            .0
            .client
            .api(
                server,
                "GET",
                &format!("/generated-assets/{id}"),
                None,
                true,
            )
            .await?;
        if detail["assetId"].as_str() != Some(id) {
            return Err(fail(
                "SERVER_RESPONSE",
                "Gear Zero returned a different asset. Please retry.",
            ));
        }
        Ok(detail)
    }
    fn same_credential(&self, server: &str, credential: &str) -> Result<()> {
        if self.0.client.secret(server, "token").as_deref() != Some(credential) {
            return Err(fail(
                "ACCOUNT_CHANGED",
                "The account changed. Reload the asset library.",
            ));
        }
        Ok(())
    }
    async fn answer_with_phase(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        generation: u64,
        phase: Arc<Mutex<ImportPhase>>,
    ) -> Result<Value> {
        // Capture before the first await: later input cannot retarget this invocation's purse.
        let automatic = if call.method.starts_with("generation.") {
            self.0.generations.journal.automatic()?
        } else {
            Vec::new()
        };
        let input = self.0.inputs.as_ref().map_or(
            crate::gear_zero_input::Selection::Standing(None),
            |inputs| inputs.capture(call.context.session_id.as_deref()),
        );
        if is_relay_connection(ctx.connection_id()) || !cfg!(any(target_os = "macos", windows)) {
            return Err(fail(
                "LOCAL_MAC_REQUIRED",
                "A local desktop connection is currently required.",
            ));
        }
        if self.0.authorizer.role_of(&requester_of(ctx)) != Some(Role::Owner) {
            return Err(fail(
                "OWNER_REQUIRED",
                "Only the local machine owner can use the asset library.",
            ));
        }
        if call.plugin_id != PLUGIN_ID
            || !matches!(
                call.contribution_id.as_str(),
                "kax.gear-zero-assets.editor" | "kax.gear-zero-assets.service"
            )
        {
            return Err(fail(
                "UNKNOWN_METHOD",
                "This plugin does not support this operation.",
            ));
        }
        let owner = format!(
            "{}:{}:{}:{}",
            ctx.connection_id(),
            call.context.machine_id,
            serde_json::to_string(&call.context).unwrap(),
            call.instance_id.as_deref().unwrap_or("service")
        );
        let params = call.params.clone().unwrap_or_else(|| json!({}));
        if call.method == "download" {
            return self.download(call, ctx, generation, &owner, &params).await;
        }
        if call.method == "view.open" {
            if !self.0.enabled.load(Ordering::SeqCst) || generation != self.generation() {
                return Err(fail("PLUGIN_DISABLED", "The plugin is disabled."));
            }
            let mut views = self.0.views.lock().unwrap();
            let view = self
                .0
                .next_view
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |v| v.checked_add(1))
                .map_err(|_| fail("REQUEST_CHANGED", "Reconnect to this machine."))?
                + 1;
            views.insert(owner.clone(), view);
            self.0.purchases.forget_owner(&owner);
            self.0.generations.forget_owner(&owner);
            self.0
                .pending
                .lock()
                .unwrap()
                .retain(|_, p| p.owner != owner);
            return Ok(json!({"viewGeneration":view}));
        }
        if let Some(session) = ctx.agent_session() {
            if call.context.session_id.as_deref() != Some(session)
                || !matches!(
                    call.method.as_str(),
                    "generation.allowance"
                        | "generation.capabilities"
                        | "generation.operations"
                        | "generation.submit"
                        | "generation.job"
                        | "generation.propose"
                )
            {
                return Err(fail(
                    "OWNER_UI_REQUIRED",
                    "Agents can only read or use their own existing finite chat allowance.",
                ));
            }
            let server = self.0.client.server_for(&params)?;
            let credential = self
                .0
                .client
                .secret(&server, "token")
                .ok_or_else(|| fail("LOGIN_REQUIRED", "Connect Gear Zero first."))?;
            return self
                .generation_answer(
                    generations::GenerationCall {
                        call,
                        ctx,
                        generation,
                        owner: &owner,
                        view: None,
                        server: &server,
                        credential: &credential,
                        input: input.clone(),
                        automatic: automatic.clone(),
                    },
                    &params,
                )
                .await;
        }
        let view = params["viewGeneration"]
            .as_u64()
            .ok_or_else(|| fail("INVALID_PARAMS", "Missing view generation."))?;
        self.check(generation, &owner, view)?;
        if call.method == "view.reset" {
            let mut views = self.0.views.lock().unwrap();
            if views.get(&owner) != Some(&view) {
                return Err(fail("REQUEST_CHANGED", "This view is closed."));
            }
            views.remove(&owner);
            self.0.purchases.forget_owner(&owner);
            self.0.generations.forget_owner(&owner);
            self.0
                .pending
                .lock()
                .unwrap()
                .retain(|_, p| p.owner != owner);
            return Ok(json!({"reset":true}));
        }
        let server = self.0.client.server_for(&params)?;
        if call.method == "status" {
            let account = if self.0.client.secret(&server, "token").is_some() {
                self.0
                    .client
                    .api(&server, "GET", "/me?libraryPurchases=1", None, true)
                    .await?
            } else {
                Value::Null
            };
            self.check(generation, &owner, view)?;
            return Ok(
                json!({"server":server,"connected":!account.is_null(),"accountId":account["id"],"name":account["name"],"canBrowseGeneratedAssets":account["canBrowseGeneratedAssets"],"canGenerateAssets":account["canGenerateAssets"],"capabilities":account["capabilities"]}),
            );
        }
        if call.method.starts_with("auth.") {
            let result = match call.method.as_str() {
                "auth.start" => {
                    (self.0.client.account_change_allowed)(&server)?;
                    let result = self.0.client.start_login(&server).await?;
                    self.check(generation, &owner, view)?;
                    self.0.client.save_login(&server, &result)?
                }
                "auth.poll" => {
                    let result = self.0.client.poll_login(&server).await?;
                    self.check(generation, &owner, view)?;
                    if result["status"] == "approved" {
                        let _auth = self.0.auth_lock.lock().await;
                        self.check(generation, &owner, view)?;
                        (self.0.client.account_change_allowed)(&server)?;
                        self.0.client.accept_login(&server, &result)?;
                    }
                    json!({"status":result["status"]})
                }
                "auth.logout" => {
                    let _auth =
                        self.0.auth_lock.try_lock().map_err(|_| {
                            fail("BUSY", "Wait for the account operation to finish.")
                        })?;
                    (self.0.client.account_change_allowed)(&server)?;
                    self.0
                        .client
                        .api(&server, "DELETE", "/me", None, true)
                        .await?;
                    self.0.client.put_secret(&server, "token", None)?;
                    json!({"connected":false})
                }
                _ => return Err(fail("UNKNOWN_METHOD", "Unknown operation.")),
            };
            self.0
                .pending
                .lock()
                .unwrap()
                .retain(|_, p| p.server != server);
            return Ok(result);
        }
        if call.method.starts_with("generation.")
            || matches!(
                call.method.as_str(),
                generations::GRANT_QUOTE | generations::GRANT_CONFIRM
            )
        {
            let credential = self.0.client.secret(&server, "token");
            if credential.is_none() && call.method != "generation.revoke" {
                return Err(fail("LOGIN_REQUIRED", "Connect Gear Zero first."));
            }
            return self
                .generation_answer(
                    generations::GenerationCall {
                        call,
                        ctx,
                        generation,
                        owner: &owner,
                        view: Some(view),
                        server: &server,
                        credential: credential.as_deref().unwrap_or(""),
                        input,
                        automatic,
                    },
                    &params,
                )
                .await;
        }
        let credential = self
            .0
            .client
            .secret(&server, "token")
            .ok_or_else(|| fail("LOGIN_REQUIRED", "Connect to Gear Zero first."))?;
        if matches!(call.method.as_str(), "wallet.read" | "wallet.ledger") {
            let account = self
                .0
                .client
                .api(&server, "GET", "/me?libraryPurchases=1", None, true)
                .await?;
            let result = self.coins_answer(&server, &account, &call.method).await?;
            self.check(generation, &owner, view)?;
            self.same_credential(&server, &credential)?;
            return Ok(result);
        }
        if matches!(
            call.method.as_str(),
            "kax-plugin-bridge.gearZero.purchase.quote"
                | "kax-plugin-bridge.gearZero.purchase.confirm"
        ) {
            let scope = purchases::PurchaseScope {
                server: &server,
                credential: &credential,
                owner: &owner,
                view,
                generation,
            };
            return if call.method == "kax-plugin-bridge.gearZero.purchase.quote" {
                self.purchase_quote(scope, &params).await
            } else {
                self.purchase_confirm(scope, &params).await
            };
        }
        self.access(
            &server,
            matches!(call.method.as_str(), "assets.list" | "assets.search"),
        )
        .await?;
        self.check(generation, &owner, view)?;
        let prefix = "/generated-assets";
        let value = match call.method.as_str() {
            "assets.list" | "assets.search" => {
                let path = list_path(&params, call.method == "assets.search")?;
                self.0.client.api(&server, "GET", &path, None, true).await?
            }
            "assets.detail" => {
                let id = asset_id(&params)?;
                self.detail(&server, id).await?
            }
            "assets.read" => {
                let id = asset_id(&params)?;
                let thumbnail = params["thumbnail"] == true;
                let meta = if thumbnail {
                    Value::Null
                } else {
                    self.detail(&server, id).await?
                };
                if !thumbnail && meta["sizeBytes"].as_u64().unwrap_or(u64::MAX) > MAX_BYTES as u64 {
                    return Err(fail("TOO_LARGE", "Asset exceeds the 32 MiB limit."));
                }
                let suffix = if thumbnail { "thumbnail" } else { "content" };
                let bytes = self
                    .0
                    .client
                    .bytes(
                        &server,
                        "GET",
                        &format!("{prefix}/{id}/{suffix}"),
                        None,
                        false,
                        true,
                    )
                    .await?;
                if bytes.len() > MAX_BYTES {
                    return Err(fail("TOO_LARGE", "Asset exceeds the preview size limit."));
                }
                if !thumbnail {
                    verify(&meta, &bytes)?;
                }
                self.check(generation, &owner, view)?;
                self.same_credential(&server, &credential)?;
                let token = uuid::Uuid::new_v4().simple().to_string();
                let filename = if thumbnail {
                    format!("{id}.webp")
                } else {
                    string(&meta, "filename")?.into()
                };
                let mime = if thumbnail {
                    "image/webp".into()
                } else {
                    string(&meta, "mime")?.into()
                };
                let value = json!({"token":token,"filename":filename,"mime":mime,"byteLength":bytes.len(),"expiresAt":crate::timestamps::format_utc_rfc3339(time::UtcDateTime::now() + time::Duration::seconds(60))});
                let mut pending = self.0.pending.lock().unwrap();
                pending.retain(|_, p| p.expires > Instant::now());
                if pending.values().map(|p| p.bytes.len()).sum::<usize>() + bytes.len()
                    > 64 * 1024 * 1024
                {
                    return Err(fail("BUSY", "Preview is busy. Please retry."));
                }
                pending.insert(
                    token.clone(),
                    Pending {
                        owner: owner.clone(),
                        server: server.clone(),
                        credential: credential.clone(),
                        view,
                        bytes,
                        filename,
                        mime,
                        expires: Instant::now() + Duration::from_secs(60),
                    },
                );
                let weak = Arc::downgrade(&self.0);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    if let Some(inner) = weak.upgrade() {
                        inner.pending.lock().unwrap().remove(&token);
                    }
                });
                value
            }
            "assets.reveal" => {
                let workspace = self
                    .0
                    .authorizer
                    .resolve_context(&call.context, &requester_of(ctx), FsAccess::Read)
                    .await?;
                let path = reveal_target(Path::new(&workspace.root), string(&params, "path")?)?;
                self.check(generation, &owner, view)?;
                self.same_credential(&server, &credential)?;
                #[cfg(target_os = "macos")]
                {
                    let status = kax_process::tokio_command("/usr/bin/open")
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .arg("-R")
                        .arg(&path)
                        .status()
                        .await
                        .map_err(|e| fail("REVEAL_FAILED", &e.to_string()))?;
                    if !status.success() {
                        return Err(fail(
                            "REVEAL_FAILED",
                            "Unable to reveal the file in Finder.",
                        ));
                    }
                }
                #[cfg(windows)]
                {
                    let display = kax_fs::paths::strip_verbatim(&path.to_string_lossy());
                    // explorer.exe /select,<path> routinely exits with status 1 even on success,
                    // so spawning the process cleanly is the reliable signal on Windows.
                    kax_process::tokio_command("explorer.exe")
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .arg(format!("/select,{display}"))
                        .spawn()
                        .map_err(|e| fail("REVEAL_FAILED", &e.to_string()))?;
                }
                #[cfg(not(any(target_os = "macos", windows)))]
                {
                    let _ = &path;
                    return Err(fail(
                        "REVEAL_FAILED",
                        "Reveal in file manager is unsupported on this platform.",
                    ));
                }
                #[cfg(any(target_os = "macos", windows))]
                json!({"done":true})
            }
            "assets.import" => {
                let workspace = self
                    .0
                    .authorizer
                    .resolve_context(&call.context, &requester_of(ctx), FsAccess::Write)
                    .await?;
                let id = asset_id(&params)?;
                let path = string(&params, "path")?;
                validate_path(path)?;
                let meta = self.detail(&server, id).await?;
                require_free_import(&meta)?;
                if meta["sizeBytes"].as_u64().unwrap_or(u64::MAX) > MAX_BYTES as u64 {
                    return Err(fail("TOO_LARGE", "Asset exceeds the 32 MiB limit."));
                }
                let bytes = self
                    .0
                    .client
                    .bytes(
                        &server,
                        "GET",
                        &format!("{prefix}/{id}/download"),
                        None,
                        false,
                        true,
                    )
                    .await?;
                verify(&meta, &bytes)?;
                self.access(&server, false).await?;
                let latest = self.detail(&server, id).await?;
                require_free_import(&latest)?;
                let current = self
                    .0
                    .authorizer
                    .resolve_context(&call.context, &requester_of(ctx), FsAccess::Write)
                    .await?;
                if current.root != workspace.root {
                    return Err(fail("WORKSPACE_CHANGED", "The target project changed."));
                }
                verify(&latest, &bytes)?;
                let worker = self.clone();
                let path_owned = path.to_owned();
                let imported = tokio::task::spawn_blocking(move || {
                    worker.check(generation, &owner, view)?;
                    worker.same_credential(&server, &credential)?;
                    write_asset_checked(Path::new(&workspace.root), &path_owned, &bytes, || {
                        let guard = worker.0.auth_lock.blocking_lock();
                        worker.check(generation, &owner, view)?;
                        worker.same_credential(&server, &credential)?;
                        begin_commit(&phase)?;
                        Ok(guard)
                    })
                })
                .await
                .map_err(|_| fail("IMPORT_IO", "The project write operation was interrupted."))??;
                // A completed atomic write remains successful if the panel closes afterwards.
                return Ok(
                    json!({"path":path,"assetId":id,"sha256":meta["sha256"],"alreadyImported":!imported}),
                );
            }
            _ => return Err(fail("UNKNOWN_METHOD", "Unknown operation.")),
        };
        self.check(generation, &owner, view)?;
        self.same_credential(&server, &credential)?;
        Ok(value)
    }
    async fn download(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        generation: u64,
        owner: &str,
        params: &Value,
    ) -> Result<Value> {
        if !ctx.supports_binary() {
            return Err(fail(
                "BINARY_REQUIRED",
                "This connection does not support preview files.",
            ));
        }
        let token = string(params, "token")?;
        let pending = {
            let mut map = self.0.pending.lock().unwrap();
            if !map
                .get(token)
                .is_some_and(|p| p.owner == owner && p.expires > Instant::now())
            {
                return Err(fail(
                    "DOWNLOAD_INVALID",
                    "Preview expired. Select the asset again.",
                ));
            }
            map.remove(token).unwrap()
        };
        self.access(&pending.server, false).await?;
        self.check(generation, owner, pending.view)?;
        self.same_credential(&pending.server, &pending.credential)?;
        let mut stream = DownloadStream::new(ctx, call);
        for chunk in pending.bytes.chunks(256 * 1024) {
            stream.push(chunk);
        }
        let (chunks, byte_length) = stream.finish();
        Ok(
            json!({"filename":pending.filename,"mime":pending.mime,"chunks":chunks,"byteLength":byte_length}),
        )
    }
}
fn asset_id(params: &Value) -> Result<&str> {
    let id = string(params, "assetId")?;
    if !id.starts_with("genasset_") || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(fail("INVALID_PARAMS", "Invalid asset ID."));
    }
    Ok(id)
}
fn list_path(params: &Value, search: bool) -> Result<String> {
    let mut parts = Vec::new();
    for key in [
        "q",
        "assetType",
        "provider",
        "gameRole",
        "animated",
        "cursor",
    ] {
        if let Some(value) = params.get(key) {
            if value.is_null() || value == "" {
                continue;
            }
            let value = if let Some(v) = value.as_str() {
                v.to_owned()
            } else if let Some(v) = value.as_bool() {
                v.to_string()
            } else {
                return Err(fail("INVALID_PARAMS", "Invalid filter parameters."));
            };
            if value.len() > 2048 {
                return Err(fail("INVALID_PARAMS", "Filter value is too long."));
            }
            let encoded: String = value
                .bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect();
            parts.push(format!("{key}={encoded}"));
        }
    }
    Ok(format!(
        "/generated-assets{}?{}",
        if search { "/search" } else { "" },
        parts.join("&")
    ))
}
// No purchase request is implemented here. Refuse absent/malformed prices as well as paid assets.
fn require_free_import(meta: &Value) -> Result<()> {
    if meta["reuseEnabled"] != true {
        return Err(fail("REUSE_PAUSED", "Asset reuse is paused."));
    }
    match meta["downloadCoinCost"].as_u64() {
        Some(0) => Ok(()),
        Some(_) => Err(fail(
            "PURCHASE_REQUIRED",
            "This asset costs coins. Purchases are not supported here yet.",
        )),
        None => Err(fail(
            "PRICE_UNAVAILABLE",
            "Gear Zero did not provide a valid download price. Import is unavailable.",
        )),
    }
}
fn verify(meta: &Value, bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_BYTES
        || meta["sizeBytes"].as_u64() != Some(bytes.len() as u64)
        || meta["sha256"].as_str() != Some(digest(bytes).as_str())
    {
        return Err(fail("CHECKSUM", "Asset verification failed. Please retry."));
    }
    Ok(())
}
fn validate_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > 4096
        || path.contains(['\\', '\0', ':'])
        || path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == ".." || p.starts_with('.'))
    {
        return Err(fail(
            "INVALID_PATH",
            "Choose a regular file path within the project.",
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn write_asset_checked<G>(
    root: &Path,
    path: &str,
    bytes: &[u8],
    before_commit: impl Fn() -> Result<G>,
) -> Result<bool> {
    use rustix::fs::{
        mkdirat, open, openat, renameat_with, unlinkat, AtFlags, Mode, OFlags, RenameFlags,
    };
    use std::io::{Read, Write};
    struct CreatedDirectories(Vec<(std::os::fd::OwnedFd, String)>);
    impl Drop for CreatedDirectories {
        fn drop(&mut self) {
            for (parent, name) in self.0.iter().rev() {
                let _ = unlinkat(parent, name.as_str(), AtFlags::REMOVEDIR);
            }
        }
    }
    let mut created = CreatedDirectories(Vec::new());
    validate_path(path)?;
    let io =
        |e: rustix::io::Errno| fail("IMPORT_IO", &format!("Unable to write to the project: {e}"));
    let mut parent = open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(io)?;
    let components: Vec<_> = path.split('/').collect();
    for component in &components[..components.len() - 1] {
        match mkdirat(&parent, *component, Mode::from_raw_mode(0o755)) {
            Ok(()) => {
                created.0.push((
                    rustix::io::dup(&parent).map_err(io)?,
                    (*component).to_owned(),
                ));
            }
            Err(rustix::io::Errno::EXIST) => {}
            Err(e) => return Err(io(e)),
        }
        parent = openat(
            &parent,
            *component,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map_err(io)?;
    }
    let name = *components.last().unwrap();
    match openat(
        &parent,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => {
            let file = std::fs::File::from(fd);
            if !file
                .metadata()
                .map_err(|e| fail("IMPORT_IO", &e.to_string()))?
                .is_file()
            {
                return Err(fail(
                    "PATH_EXISTS",
                    "The destination is not a regular file. Choose another name.",
                ));
            }
            let mut existing = Vec::new();
            file.take(MAX_BYTES as u64 + 1)
                .read_to_end(&mut existing)
                .map_err(|e| fail("IMPORT_IO", &e.to_string()))?;
            if existing == bytes {
                return Ok(false);
            }
            return Err(fail(
                "PATH_EXISTS",
                "A file with different content already exists. Choose another filename.",
            ));
        }
        Err(rustix::io::Errno::NOENT) => {}
        Err(e) => return Err(io(e)),
    }
    let temp = format!(".asset-{}.tmp", uuid::Uuid::new_v4().simple());
    let fd = openat(
        &parent,
        temp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW,
        Mode::from_raw_mode(0o644),
    )
    .map_err(io)?;
    let result = (|| {
        let mut file = std::fs::File::from(fd);
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(|e| fail("IMPORT_IO", &e.to_string()))?;
        let _guard = before_commit()?;
        renameat_with(
            &parent,
            temp.as_str(),
            &parent,
            name,
            RenameFlags::NOREPLACE,
        )
        .map_err(|e| {
            if e == rustix::io::Errno::EXIST {
                fail(
                    "PATH_EXISTS",
                    "The destination file was just created. Rename it or retry.",
                )
            } else {
                io(e)
            }
        })?;
        drop(_guard);
        // The rename already committed. Report success even if directory durability is unavailable.
        if let Err(error) = rustix::fs::fsync(&parent) {
            eprintln!("[kax] asset imported; directory fsync unavailable: {error}");
        }
        Ok(true)
    })();
    let _ = unlinkat(&parent, temp.as_str(), AtFlags::empty());
    result
}
#[cfg(windows)]
fn write_asset_checked<G>(
    root: &Path,
    path: &str,
    bytes: &[u8],
    before_commit: impl Fn() -> Result<G>,
) -> Result<bool> {
    validate_path(path)?;
    kax_daemon_support::win_fs::write_checked_no_replace(
        root,
        Path::new(path),
        bytes,
        MAX_BYTES as u64,
        before_commit,
        |e| fail("IMPORT_IO", &format!("Unable to write to the project: {e}")),
        || {
            fail(
                "PATH_EXISTS",
                "The destination is not a regular file. Choose another name.",
            )
        },
        || {
            fail(
                "PATH_EXISTS",
                "A file with different content already exists. Choose another filename.",
            )
        },
        || {
            fail(
                "PATH_EXISTS",
                "The destination file was just created. Rename it or retry.",
            )
        },
    )
}
#[cfg(not(any(target_os = "macos", windows)))]
fn write_asset_checked<G>(
    _root: &Path,
    _path: &str,
    _bytes: &[u8],
    _before_commit: impl Fn() -> Result<G>,
) -> Result<bool> {
    Err(fail(
        "LOCAL_MAC_REQUIRED",
        "Only local macOS or Windows connections are supported.",
    ))
}

impl ServicePlugin for Router {
    fn writes(&self, method: &str) -> Option<bool> {
        Some(!matches!(
            method,
            "generation.allowance"
                | "generation.capabilities"
                | "generation.operations"
                | "generation.builds"
        ))
    }
    fn on_disconnect(&self, connection_id: &str) {
        let prefix = format!("{connection_id}:");
        self.0
            .auto_reviews
            .lock()
            .unwrap()
            .retain(|_, r| !r.owner.starts_with(&prefix));
        self.0.purchases.forget_connection(&prefix);
        self.0.generations.forget_connection(&prefix);
        self.0
            .input_reviews
            .lock()
            .unwrap()
            .retain(|_, review| !review.owner.starts_with(&prefix));
        self.0
            .views
            .lock()
            .unwrap()
            .retain(|owner, _| !owner.starts_with(&prefix));
        self.0
            .pending
            .lock()
            .unwrap()
            .retain(|_, pending| !pending.owner.starts_with(&prefix));
    }
    fn generation(&self) -> u64 {
        self.0.generation.load(Ordering::SeqCst)
    }
    fn set_enabled(&self, enabled: bool) {
        if let Some(inputs) = &self.0.inputs {
            inputs.set_enabled(enabled);
        }
        if self.0.enabled.swap(enabled, Ordering::SeqCst) != enabled {
            self.0.generation.fetch_add(1, Ordering::SeqCst);
        }
        if !enabled {
            self.0.input_reviews.lock().unwrap().clear();
            self.0.auto_reviews.lock().unwrap().clear();
            self.0.purchases.clear();
            self.0.generations.clear();
            self.0.pending.lock().unwrap().clear();
            self.0.views.lock().unwrap().clear();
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
            if auto_routes::is_host(&call.method) {
                let result = router
                    .automatic_answer(&call, ctx.clone(), generation)
                    .await;
                crate::asset_studio::router::reply(ctx.as_ref(), &call, result);
                return;
            }
            if input_routes::is_host(&call.method) {
                let result = router.input_answer(&call, ctx.clone(), generation).await;
                crate::asset_studio::router::reply(ctx.as_ref(), &call, result);
                return;
            }
            let phase = Arc::new(Mutex::new(ImportPhase::default()));
            let mut result = await_call(
                router.answer_with_phase(&call, ctx.as_ref(), generation, phase.clone()),
                phase,
                CALL_TIMEOUT,
            )
            .await;
            if call.method == "kax-plugin-bridge.gearZero.purchase.confirm"
                && result.as_ref().is_err_and(|e| e.code == "DOWNLOAD_TIMEOUT")
            {
                result = Err(crate::gear_zero_wallet::uncertain());
            }
            if call.method == "generation.submit"
                && result.as_ref().is_err_and(|e| e.code == "DOWNLOAD_TIMEOUT")
            {
                result = Err(generations::uncertain());
            }
            if call.method.starts_with("auth.") {
                if let Err(error) = &mut result {
                    if error.code == "DOWNLOAD_TIMEOUT" {
                        *error = fail(
                            "LOGIN_TIMEOUT",
                            "The account operation timed out. Connect your account again.",
                        );
                    }
                }
            }
            crate::asset_studio::router::reply(ctx.as_ref(), &call, result);
        })
    }
    fn refuse(&self, ctx: &dyn ReplyContext, call: &PluginCall, message: &str) {
        crate::asset_studio::router::reply_unroutable(ctx, call, message);
    }
}

#[cfg(all(test, any(target_os = "macos", windows)))]
#[path = "gear_zero_assets_tests.rs"]
mod tests;

#[cfg(all(test, any(target_os = "macos", windows)))]
#[path = "gear_zero_generation_tests.rs"]
mod generation_tests;
