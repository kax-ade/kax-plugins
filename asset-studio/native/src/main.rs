//! Hybrid native Rust plugin worker for `cadre.asset-studio`.
//!
//! Runs Codex native image generation (`nativeImages.*`), download token minting/redemption,
//! and 256 KiB binary chunk streaming (`ServiceChunk` -> `plugin.asset-studio.download.chunk`)
//! natively in Rust while forwarding canvas/project/image operations to the bundled
//! `service/service.mjs` Node worker over IPC v1.

pub mod native_images;
pub mod native_process;
pub mod tokens;

pub use cadre_plugin_studio_common::native_files;
pub use cadre_plugin_studio_common::{StudioError, StudioResult};

pub mod toolbox_custody {
    pub use cadre_plugin_studio_common::toolbox_custody::check;
}

pub mod gear_zero_api {
    pub use cadre_plugin_studio_common::sha256_hex as digest;
}

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use cadre_plugin_sdk::{
    serve, CallRequest, CallResponse, DeliveredEvent, NativePlugin, PluginContext, PluginError,
    PluginManifestInfo,
};
use cadre_plugin_studio_common::node_supervisor::NodeServiceSupervisor;
use cadre_plugin_studio_common::{sha256_hex, state_dir};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use tokens::{DownloadToken, DownloadTokens, ServiceFacts, TokenCaller};

const PLUGIN_ID: &str = "cadre.asset-studio";
const SERVICE_ID: &str = "cadre.asset-studio.service";
const DOWNLOAD_CHUNK_TYPE: &str = "plugin.asset-studio.download.chunk";
const DOWNLOAD_CHUNK_BYTES: usize = 256 * 1024;
const SERVICE_READ_BYTES: u64 = 4 * 1024 * 1024;

const CREDENTIAL_METHODS: &[&str] = &[
    "createAsset",
    "editAsset",
    "startOperation",
    "providerModels",
];

fn hands_credential(op: &str) -> bool {
    CREDENTIAL_METHODS.contains(&op)
}

#[cfg(test)]
pub mod supervisor {
    pub trait Launcher: Send + Sync {
        fn spawn(&self) -> std::io::Result<tokio::process::Child>;
    }
}

/// Enable-generation fence passed to `NativeImages`.
pub struct Supervisor {
    enabled: AtomicBool,
    generation: AtomicU64,
}

impl Supervisor {
    #[cfg(test)]
    pub fn new(_launcher: Arc<dyn supervisor::Launcher>) -> Self {
        Self::new_fence()
    }

    fn new_fence() -> Self {
        Self {
            enabled: AtomicBool::new(true),
            generation: AtomicU64::new(0),
        }
    }

    pub fn admits(&self, generation: u64) -> bool {
        self.enabled.load(Ordering::Acquire)
            && self.generation.load(Ordering::Acquire) == generation
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn disable(&self) {
        self.enabled.store(false, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
struct StudioConfig {
    provider: String,
    base_url: Option<String>,
    model: Option<String>,
    credential_profile: String,
    max_bytes: u64,
    max_concurrent: u32,
    confirm_above_usd: Option<String>,
}

impl Default for StudioConfig {
    fn default() -> Self {
        Self {
            provider: "openai-compatible".into(),
            base_url: None,
            model: None,
            credential_profile: "OPENAI_API_KEY".into(),
            max_bytes: 20 * 1024 * 1024,
            max_concurrent: 2,
            confirm_above_usd: None,
        }
    }
}

impl StudioConfig {
    fn read(daemon_state: &Path, caller_settings: &Value) -> Self {
        if let Some(obj) = caller_settings.as_object() {
            if !obj.is_empty() {
                if let Ok(cfg) = serde_json::from_value(caller_settings.clone()) {
                    return cfg;
                }
            }
        }
        std::fs::read_to_string(daemon_state.join("cadre.asset-studio.json"))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    fn for_service(&self, credential_present: bool) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or_default();
        value["credentialPresent"] = credential_present.into();
        value
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn decode<T: for<'de> Deserialize<'de>>(value: Value) -> StudioResult<T> {
    serde_json::from_value(value).map_err(|error| {
        StudioError::new(
            "INTERNAL_ERROR",
            format!("The Asset Studio service answered with something unexpected: {error}"),
        )
    })
}

struct AssetStudioPlugin {
    daemon_state: PathBuf,
    native_images: Arc<native_images::NativeImages>,
    supervisor_fence: Arc<Supervisor>,
    node: NodeServiceSupervisor,
    tokens: Arc<DownloadTokens>,
}

impl AssetStudioPlugin {
    fn new() -> Self {
        let daemon_state = std::env::var_os("CADRE_DAEMON_STATE_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(state_dir);
        Self {
            native_images: native_images::NativeImages::new(daemon_state.clone()),
            daemon_state,
            supervisor_fence: Arc::new(Supervisor::new_fence()),
            node: NodeServiceSupervisor::new("service.mjs"),
            tokens: Arc::new(DownloadTokens::default()),
        }
    }

    async fn resolve_credential(&self, ctx: &PluginContext, profile: &str) -> Option<String> {
        if let Ok(reply) = ctx
            .call_service("cadre.credentials", "plugin.secrets", json!({}))
            .await
        {
            if let Some(key) = reply
                .value
                .get("secrets")
                .and_then(|s| s.get("apiKey"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return Some(key.to_owned());
            }
        }
        if !profile.is_empty() {
            if let Ok(reply) = ctx
                .call_service(
                    "cadre.credentials",
                    "provider.credential",
                    json!({ "profile": profile }),
                )
                .await
            {
                if let Some(val) = reply
                    .value
                    .get("value")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    return Some(val.to_owned());
                }
            }
        }
        None
    }

    fn token_caller(&self, req: &CallRequest, epoch: u64) -> TokenCaller {
        TokenCaller {
            connection_id: req
                .caller
                .connection_id
                .clone()
                .unwrap_or_else(|| "local".into()),
            session_id: req.caller.session_id.clone(),
            workspace: req.workspace.clone(),
            plugin_id: PLUGIN_ID.to_owned(),
            contribution_id: req
                .caller
                .contribution_id
                .clone()
                .unwrap_or_else(|| SERVICE_ID.to_owned()),
            instance_id: req.caller.instance_id.clone(),
            service_epoch: epoch,
        }
    }

    fn issue(
        &self,
        req: &CallRequest,
        epoch: u64,
        facts: &ServiceFacts,
    ) -> StudioResult<DownloadToken> {
        let ceiling = StudioConfig::read(&self.daemon_state, &req.caller.settings)
            .max_bytes
            .saturating_mul(8);
        self.tokens.issue(
            &self.token_caller(req, epoch),
            &req.workspace,
            facts,
            ceiling,
            now_ms(),
        )
    }

    async fn service(
        &self,
        ctx: &PluginContext,
        req: &CallRequest,
        op: &str,
        params: Value,
        blob: Vec<u8>,
    ) -> StudioResult<cadre_plugin_studio_common::node_supervisor::NodeServiceReply> {
        toolbox_custody::check(Path::new(&req.workspace), &params)?;
        let config = StudioConfig::read(&self.daemon_state, &req.caller.settings);
        let configured_secret = self
            .resolve_credential(ctx, &config.credential_profile)
            .await;
        let secret = if hands_credential(op) {
            configured_secret.clone()
        } else {
            None
        };
        let mut service_config = config.for_service(configured_secret.is_some());
        let revision = sha256_hex(
            &serde_json::to_vec(&(&config, configured_secret.as_deref().map(str::trim))).unwrap(),
        );
        if params
            .get("expectedProviderRevision")
            .is_some_and(|expected| expected.as_str() != Some(revision.as_str()))
        {
            return Err(StudioError::recoverable(
                "PROVIDER_CHANGED",
                "The configured image provider or credential changed. Review the request again.",
            ));
        }
        service_config["providerRevision"] = json!(revision);
        let body = json!({ "config": service_config, "params": params });
        self.node
            .call(ctx, op, &req.workspace, req.can_write, body, blob, secret)
            .await
    }

    async fn get_project(&self, ctx: &PluginContext, req: &CallRequest) -> StudioResult<Value> {
        #[derive(Deserialize)]
        struct Answer {
            project: Value,
            #[serde(default)]
            previews: Vec<ServiceFacts>,
        }
        let answered = self
            .service(ctx, req, "getProject", req.params.clone(), Vec::new())
            .await?;
        let answer: Answer = decode(answered.value)?;
        let mut previews = serde_json::Map::new();
        for facts in &answer.previews {
            let Some(version_id) = facts.target.get("versionId").and_then(|v| v.as_str()) else {
                continue;
            };
            let token = self.issue(req, answered.epoch, facts)?;
            previews.insert(
                version_id.to_string(),
                serde_json::to_value(token).unwrap_or_default(),
            );
        }
        Ok(json!({ "project": answer.project, "previews": previews }))
    }

    async fn mint(&self, ctx: &PluginContext, req: &CallRequest) -> StudioResult<DownloadToken> {
        let answered = self
            .service(ctx, req, &req.method, req.params.clone(), Vec::new())
            .await?;
        let facts: ServiceFacts = decode(answered.value)?;
        self.issue(req, answered.epoch, &facts)
    }

    async fn download(&self, ctx: &PluginContext, req: &CallRequest) -> StudioResult<Value> {
        if !req.caller.supports_binary {
            return Err(StudioError::denied(
                "no-binary-channel",
                "This connection cannot carry bulk payloads.",
            ));
        }
        let token = req
            .params
            .get("token")
            .and_then(|t| t.as_str())
            .unwrap_or_default();
        let epoch = self.node.epoch();
        let record = self
            .tokens
            .redeem(token, &self.token_caller(req, epoch), now_ms())?;
        if record.workspace != req.workspace {
            return Err(StudioError::recoverable(
                "DOWNLOAD_INVALID",
                "Download token is invalid or expired.",
            ));
        }

        let mut pending: Vec<u8> = Vec::new();
        let mut seq: u64 = 0;
        let mut sent: u64 = 0;
        let mut offset: u64 = 0;
        if record.byte_length == 0 {
            ctx.send_chunk(
                req.id,
                0,
                json!({
                    "type": DOWNLOAD_CHUNK_TYPE,
                    "final": true,
                    "contentType": "application/octet-stream",
                }),
                Vec::new(),
            )
            .map_err(|err| StudioError::new("STREAM_ERROR", err.to_string()))?;
            seq = 1;
        } else {
            while offset < record.byte_length {
                let length = SERVICE_READ_BYTES.min(record.byte_length - offset);
                let window = json!({ "target": record.target, "offset": offset, "length": length });
                let answered = self
                    .service(ctx, req, "readDownload", window, Vec::new())
                    .await?;
                if answered.epoch != epoch {
                    return Err(StudioError::recoverable(
                        "DOWNLOAD_INVALID",
                        "The download was interrupted by a service restart.",
                    ));
                }
                let got = answered.blob.len() as u64;
                if got == 0 {
                    return Err(StudioError::recoverable(
                        "DOWNLOAD_TRUNCATED",
                        "Download ended early before all bytes were read.",
                    ));
                }
                if got > length {
                    return Err(StudioError::new(
                        "INTERNAL_ERROR",
                        "The service answered with more bytes than were asked for.",
                    ));
                }
                offset += got;
                pending.extend_from_slice(&answered.blob);
                while pending.len() > DOWNLOAD_CHUNK_BYTES {
                    let chunk: Vec<u8> = pending.drain(..DOWNLOAD_CHUNK_BYTES).collect();
                    sent += chunk.len() as u64;
                    ctx.send_chunk(
                        req.id,
                        seq,
                        json!({
                            "type": DOWNLOAD_CHUNK_TYPE,
                            "final": false,
                            "contentType": "application/octet-stream",
                        }),
                        chunk,
                    )
                    .map_err(|err| StudioError::new("STREAM_ERROR", err.to_string()))?;
                    seq += 1;
                }
            }
            if !pending.is_empty() {
                sent += pending.len() as u64;
                ctx.send_chunk(
                    req.id,
                    seq,
                    json!({
                        "type": DOWNLOAD_CHUNK_TYPE,
                        "final": true,
                        "contentType": "application/octet-stream",
                    }),
                    pending,
                )
                .map_err(|err| StudioError::new("STREAM_ERROR", err.to_string()))?;
                seq += 1;
            }
            if sent != record.byte_length {
                return Err(StudioError::recoverable(
                    "DOWNLOAD_TRUNCATED",
                    "Download byte count did not match expected artifact size.",
                ));
            }
        }
        Ok(json!({
            "filename": record.filename,
            "mime": record.mime,
            "byteLength": sent,
            "chunks": seq,
        }))
    }
}

#[async_trait]
impl NativePlugin for AssetStudioPlugin {
    fn info(&self) -> PluginManifestInfo {
        PluginManifestInfo {
            plugin_id: PLUGIN_ID.into(),
            plugin_version: env!("CARGO_PKG_VERSION").into(),
            services: vec![SERVICE_ID.into()],
            hooks: Vec::new(),
        }
    }

    async fn call(
        &self,
        ctx: &PluginContext,
        req: CallRequest,
    ) -> Result<CallResponse, PluginError> {
        if req.caller_plugin.is_some() {
            return Err(PluginError::new(
                "DENIED:ui-only",
                "Asset Studio methods are restricted to authorized UI callers.",
            ));
        }
        if req.method.starts_with("nativeImages.") {
            if req.workspace.is_empty() {
                return Err(PluginError::new(
                    "DENIED:no-workspace",
                    "No authorized workspace.",
                ));
            }
            let needs_write = req.method != "nativeImages.readiness"
                && req.method != "nativeImages.status";
            if needs_write && !req.can_write {
                return Err(PluginError::new(
                    "DENIED:read-only",
                    "Write access is required for native image mutations.",
                ));
            }
            let value = self
                .native_images
                .call(
                    &req.workspace,
                    &req.method,
                    req.params,
                    Arc::clone(&self.supervisor_fence),
                    self.supervisor_fence.generation(),
                )
                .await
                .map_err(PluginError::from)?;
            return Ok(CallResponse::json(value));
        }

        let outcome = match req.method.as_str() {
            "getProject" => self.get_project(ctx, &req).await,
            "resource.download" | "document.download" | "export" | "exportPack"
            | "downloadToken" => self
                .mint(ctx, &req)
                .await
                .map(|token| serde_json::to_value(token).unwrap_or_default()),
            "download" => self.download(ctx, &req).await,
            _ => self
                .service(ctx, &req, &req.method, req.params.clone(), req.blob.clone())
                .await
                .map(|reply| reply.value),
        };
        let value = outcome.map_err(PluginError::from)?;
        Ok(CallResponse::json(value))
    }

    async fn on_event(&self, _ctx: &PluginContext, event: DeliveredEvent) {
        if event.topic == "connection.closed" {
            if let Some(conn) = event.payload.get("connectionId").and_then(Value::as_str) {
                self.tokens.drop_connection(conn);
                if !conn.starts_with("relay:") {
                    self.tokens.drop_connection(&format!("relay:{conn}"));
                }
            }
        }
    }
}

impl Drop for AssetStudioPlugin {
    fn drop(&mut self) {
        self.supervisor_fence.disable();
        self.native_images.disable();
    }
}

#[tokio::main]
async fn main() {
    if let Err(err) = serve(AssetStudioPlugin::new()).await {
        eprintln!("cadre-plugin-asset-studio exited with error: {err}");
        std::process::exit(1);
    }
}
