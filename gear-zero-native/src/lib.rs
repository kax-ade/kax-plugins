//! Shared native Rust plugin runtime for `cadre.gear-zero-sync`, `cadre.gear-zero-help`,
//! and `cadre.gear-zero-assets`.
//!
//! All live cross-plugin and kernel dependencies (`cadre.tripo.coin-gate`,
//! `cadre.game-build.funding`, `cadre.sessions`, `cadre.runtime`, `cadre.authz`) route
//! strictly through the microkernel `ServiceBus`.

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
mod font_subset;
pub mod gear_zero_allowance;
mod gear_zero_api;
pub mod gear_zero_assets;
mod gear_zero_input;
mod gear_zero_operations;
pub mod gear_zero_sync;
mod gear_zero_wallet;
pub mod godot_discovery;
pub mod http;
mod timestamps;
mod toolbox_custody;

use std::path::PathBuf;
use std::sync::Mutex;

use cadre_plugin_sdk::PluginContext;
use serde_json::{json, Value};

pub mod owned_child {
    pub use cadre_plugin_studio_common::owned_child::OwnedChild;
}

pub mod plugins {
    pub use cadre_plugin_orchestration::plugins::ServicePlugin;

    pub mod packages {
        use std::collections::HashMap;
        use std::path::{Path, PathBuf};

        #[derive(Clone)]
        pub struct ServiceEntry {
            pub script: PathBuf,
            pub cwd: PathBuf,
        }

        pub struct LoadedPackage {
            entry: Option<ServiceEntry>,
        }

        impl LoadedPackage {
            #[must_use]
            pub fn service_entry(&self) -> Option<ServiceEntry> {
                self.entry.clone()
            }
        }

        pub struct PackageRoots {
            roots: Vec<PathBuf>,
        }

        impl PackageRoots {
            #[must_use]
            pub fn discover(state_dir: &Path) -> Self {
                let mut roots = Vec::new();
                if let Ok(exe) = std::env::current_exe() {
                    if let Some(pkg) = exe.parent().and_then(Path::parent) {
                        roots.push(pkg.to_path_buf());
                    }
                }
                if let Some(root) = std::env::var_os("CADRE_PLUGIN_ROOT") {
                    roots.push(PathBuf::from(root));
                }
                roots.push(state_dir.join("plugins").join("packages"));
                Self { roots }
            }
        }

        #[must_use]
        pub fn daemon_version() -> String {
            "0.2.25".to_owned()
        }

        pub struct Roster {
            pub packages: HashMap<String, LoadedPackage>,
        }

        #[must_use]
        pub fn load_roster(roots: &PackageRoots, _version: &str) -> Roster {
            let mut packages = HashMap::new();
            for root in &roots.roots {
                let direct = root.join("service").join("service.mjs");
                if direct.is_file() {
                    if let Ok(raw) = std::fs::read_to_string(root.join("manifest.json")) {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                            if let Some(id) = v.get("id").and_then(serde_json::Value::as_str) {
                                packages.insert(
                                    id.to_owned(),
                                    LoadedPackage {
                                        entry: Some(ServiceEntry {
                                            script: direct.clone(),
                                            cwd: root.join("service"),
                                        }),
                                    },
                                );
                            }
                        }
                    }
                }
                let Ok(entries) = std::fs::read_dir(root) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let dir = entry.path();
                    for candidate in [
                        dir.join("dist").join("service").join("service.mjs"),
                        dir.join("service").join("service.mjs"),
                        dir.join("service.mjs"),
                    ] {
                        if !candidate.is_file() {
                            continue;
                        }
                        let manifest = dir.join("manifest.json");
                        if let Ok(raw) = std::fs::read_to_string(manifest) {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                                if let Some(id) = v.get("id").and_then(serde_json::Value::as_str) {
                                    let cwd = candidate
                                        .parent()
                                        .map(Path::to_path_buf)
                                        .unwrap_or_else(|| dir.clone());
                                    packages.entry(id.to_owned()).or_insert(LoadedPackage {
                                        entry: Some(ServiceEntry {
                                            script: candidate,
                                            cwd,
                                        }),
                                    });
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            Roster { packages }
        }
    }
}

/// Shared handle to the live `PluginContext` for `ServiceBus` RPCs.
#[derive(Default)]
pub struct BusClient {
    ctx: Mutex<Option<PluginContext>>,
}

impl BusClient {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bind(&self, ctx: &PluginContext) {
        *self
            .ctx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ctx.clone());
    }

    pub(crate) fn context(&self) -> Result<PluginContext, String> {
        self.ctx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or_else(|| "ServiceBus context is not yet bound.".to_owned())
    }
}

pub mod asset_studio {
    use std::sync::Arc;

    use cadre_fs::{FsAccess, FsAuthorizer, FsDecision, FsDenialReason, FsRequester};
    pub use cadre_plugin_studio_common::{
        filtered_service_env, native_files, StudioError, StudioResult,
    };
    use cadre_protocol::generated::{PluginContextRef, PluginScopeLevel, Role};

    pub mod router {
        use cadre_fs::ReplyContext;
        pub use cadre_plugin_orchestration::asset_studio::router::{reply, reply_unroutable};
        use cadre_protocol::generated::{BinaryFrameHeader, PluginCall};

        const DOWNLOAD_CHUNK_BYTES: usize = 256 * 1024;
        const DOWNLOAD_CHUNK_TYPE: &str = "plugin.chunk";

        pub(crate) struct DownloadStream<'a> {
            ctx: &'a dyn ReplyContext,
            call: &'a PluginCall,
            pending: Vec<u8>,
            seq: i64,
            sent: u64,
        }

        impl<'a> DownloadStream<'a> {
            pub(crate) fn new(ctx: &'a dyn ReplyContext, call: &'a PluginCall) -> Self {
                Self {
                    ctx,
                    call,
                    pending: Vec::new(),
                    seq: 0,
                    sent: 0,
                }
            }

            pub(crate) fn push(&mut self, bytes: &[u8]) {
                self.pending.extend_from_slice(bytes);
                while self.pending.len() > DOWNLOAD_CHUNK_BYTES {
                    let chunk: Vec<u8> = self.pending.drain(..DOWNLOAD_CHUNK_BYTES).collect();
                    self.emit(&chunk, false);
                }
            }

            pub(crate) fn finish(mut self) -> (i64, u64) {
                if !self.pending.is_empty() {
                    let last = std::mem::take(&mut self.pending);
                    self.emit(&last, true);
                }
                (self.seq, self.sent)
            }

            fn emit(&mut self, chunk: &[u8], final_frame: bool) {
                self.ctx.reply_binary(
                    BinaryFrameHeader {
                        r#type: DOWNLOAD_CHUNK_TYPE.to_string(),
                        request_id: self.call.request_id.clone().unwrap_or_default(),
                        machine_id: Some(self.call.context.machine_id.clone()),
                        session_id: self.call.context.session_id.clone(),
                        seq: Some(self.seq),
                        r#final: Some(final_frame),
                        content_type: Some("application/octet-stream".to_string()),
                        cols: None,
                        error: None,
                        rows: None,
                        truncated: None,
                    },
                    chunk,
                );
                self.seq += 1;
                self.sent += chunk.len() as u64;
            }
        }
    }

    pub trait SessionWorkspaces: Send + Sync {
        fn cwd_of(&self, session_id: &str) -> Option<String>;
    }

    pub struct ManagerSessions(pub cadre_daemon::SessionManager);

    impl SessionWorkspaces for ManagerSessions {
        fn cwd_of(&self, session_id: &str) -> Option<String> {
            self.0
                .list_session_summaries()
                .into_iter()
                .find(|session| session.session_id == session_id)
                .map(|session| session.cwd)
        }
    }

    #[derive(Clone, Debug)]
    pub struct Workspace {
        pub root: String,
        pub role: Role,
    }

    impl Workspace {
        #[must_use]
        pub fn can_write(&self) -> bool {
            matches!(self.role, Role::Owner | Role::Collaborator)
        }
    }

    #[derive(Clone)]
    pub enum StudioAuthorizer {
        Local {
            sessions: Arc<dyn SessionWorkspaces>,
            fs: Arc<FsAuthorizer>,
        },
        Bus {
            bus: Arc<crate::BusClient>,
        },
    }

    impl StudioAuthorizer {
        #[must_use]
        pub fn new(sessions: Arc<dyn SessionWorkspaces>, fs: Arc<FsAuthorizer>) -> Self {
            Self::Local { sessions, fs }
        }

        #[must_use]
        pub fn bus(bus: Arc<crate::BusClient>) -> Self {
            Self::Bus { bus }
        }

        pub fn role_of(&self, requester: &FsRequester) -> Option<Role> {
            match self {
                Self::Local { fs, .. } => fs.role_of(requester),
                Self::Bus { .. } => match requester.connection_id.split_once("::role:") {
                    Some((_, "owner")) => Some(Role::Owner),
                    Some((_, "collaborator")) => Some(Role::Collaborator),
                    Some((_, "observer")) => Some(Role::Observer),
                    _ => None,
                },
            }
        }

        pub(crate) fn check_session_root(
            &self,
            session_id: &str,
            requester: &FsRequester,
            expected_root: &str,
        ) -> StudioResult<()> {
            match self {
                Self::Local { sessions, fs } => {
                    let expected = cadre_fs::paths::strip_verbatim(expected_root);
                    let expected_path = std::path::Path::new(&expected);
                    if fs.role_of(requester) != Some(Role::Owner)
                        || sessions
                            .cwd_of(session_id)
                            .and_then(|cwd| std::fs::canonicalize(cwd).ok())
                            .and_then(|path| path.to_str().map(cadre_fs::paths::strip_verbatim))
                            .map(std::path::PathBuf::from)
                            .as_deref()
                            != Some(expected_path)
                    {
                        return Err(StudioError::recoverable(
                            "WORKSPACE_CHANGED",
                            "The native chat or its workspace changed. No generation was admitted.",
                        ));
                    }
                    Ok(())
                }
                Self::Bus { bus } => {
                    if self.role_of(requester) != Some(Role::Owner) {
                        return Err(StudioError::recoverable(
                            "WORKSPACE_CHANGED",
                            "The native chat or its workspace changed. No generation was admitted.",
                        ));
                    }
                    let ctx = bus.context().map_err(|_| {
                        StudioError::recoverable(
                            "WORKSPACE_CHANGED",
                            "Authorization service is unavailable. No generation was admitted.",
                        )
                    })?;
                    let session_id = session_id.to_owned();
                    let expected_root = expected_root.to_owned();
                    tokio::task::block_in_place(|| {
                        tokio::runtime::Handle::current().block_on(async {
                            ctx.call_service(
                                "cadre.authz",
                                "check_session_root",
                                serde_json::json!({
                                    "sessionId": session_id,
                                    "expectedRoot": expected_root,
                                }),
                            )
                            .await
                            .map(|_| ())
                            .map_err(|_| {
                                StudioError::recoverable(
                                    "WORKSPACE_CHANGED",
                                    "The native chat or its workspace changed. No generation was admitted.",
                                )
                            })
                        })
                    })
                }
            }
        }

        async fn resolve_path_local(
            fs: &FsAuthorizer,
            cwd: &str,
            requester: &FsRequester,
            access: FsAccess,
        ) -> StudioResult<Workspace> {
            let Some(role) = fs.role_of(requester) else {
                return Err(StudioError::denied(
                    "no-role",
                    "You have no role on this machine.",
                ));
            };
            match fs.authorize(requester, cwd, access).await {
                FsDecision::Allowed { path, .. } => Ok(Workspace { root: path, role }),
                FsDecision::Denied { reason, .. } => {
                    let (denial, message) = match reason {
                        FsDenialReason::NoRole => ("no-role", "You have no role on this machine."),
                        FsDenialReason::ReadOnlyRole => {
                            ("read-only-role", "Your role on this machine is read-only.")
                        }
                        FsDenialReason::OutsideRoots | FsDenialReason::SymlinkEscape => (
                            "no-workspace",
                            "That directory is not a workspace granted to you.",
                        ),
                        _ => (
                            "no-policy",
                            "This daemon has no plugin policy for that directory.",
                        ),
                    };
                    Err(StudioError::denied(denial, message))
                }
            }
        }

        pub async fn resolve_context(
            &self,
            context: &PluginContextRef,
            requester: &FsRequester,
            access: FsAccess,
        ) -> StudioResult<Workspace> {
            match self {
                Self::Local { sessions, fs } => {
                    if fs.role_of(requester).is_none() {
                        return Err(StudioError::denied(
                            "no-role",
                            "You have no role on this machine.",
                        ));
                    }
                    match cadre_protocol::plugin_anchors::plugin_level_of(context) {
                        PluginScopeLevel::Session => {
                            let sid = context.session_id.as_deref().unwrap_or_default();
                            let Some(cwd) = sessions.cwd_of(sid) else {
                                return Err(StudioError {
                                    denial: Some("session-unknown".into()),
                                    ..StudioError::recoverable(
                                        "WORKSPACE_REQUIRED",
                                        "This daemon does not know that session.",
                                    )
                                });
                            };
                            if cwd.trim().is_empty() {
                                return Err(StudioError {
                                    denial: Some("session-unsupported".into()),
                                    ..StudioError::recoverable(
                                        "WORKSPACE_REQUIRED",
                                        "That session has no workspace on this machine.",
                                    )
                                });
                            }
                            Self::resolve_path_local(fs, &cwd, requester, access).await
                        }
                        PluginScopeLevel::Project => {
                            let cwd = context.workspace_path.as_deref().unwrap_or_default();
                            Self::resolve_path_local(fs, cwd, requester, access).await
                        }
                        PluginScopeLevel::Machine | PluginScopeLevel::App => {
                            Err(StudioError::recoverable(
                                "WORKSPACE_REQUIRED",
                                "This call needs a project directory or a chat.",
                            ))
                        }
                    }
                }
                Self::Bus { .. } => {
                    let role = self.role_of(requester).ok_or_else(|| {
                        StudioError::denied("no-policy", "The caller has no role on this machine.")
                    })?;
                    if access == FsAccess::Write && role == Role::Observer {
                        return Err(StudioError::denied(
                            "read-only",
                            "This session is read-only.",
                        ));
                    }
                    let root = context
                        .workspace_path
                        .clone()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            StudioError::denied("no-workspace", "No authorized workspace.")
                        })?;
                    Ok(Workspace { root, role })
                }
            }
        }

        pub async fn resolve_retained_root(
            &self,
            canonical: &std::path::Path,
            requester: &FsRequester,
            access: FsAccess,
        ) -> StudioResult<Workspace> {
            match self {
                Self::Local { fs, .. } => {
                    for grant in fs.roots_for(requester) {
                        let Ok(granted) = std::fs::canonicalize(&grant.path) else {
                            continue;
                        };
                        if let Ok(relative) = canonical.strip_prefix(&granted) {
                            let spelled = std::path::Path::new(&grant.path).join(relative);
                            let workspace = Self::resolve_path_local(
                                fs,
                                &spelled.to_string_lossy(),
                                requester,
                                access,
                            )
                            .await?;
                            if std::fs::canonicalize(&workspace.root)
                                .is_ok_and(|root| root == canonical)
                            {
                                return Ok(workspace);
                            }
                        }
                    }
                    Err(StudioError::denied(
                        "no-workspace",
                        "The original project is no longer granted to you.",
                    ))
                }
                Self::Bus { bus } => {
                    let role = self.role_of(requester).ok_or_else(|| {
                        StudioError::denied("no-policy", "The caller has no role on this machine.")
                    })?;
                    if access == FsAccess::Write && role == Role::Observer {
                        return Err(StudioError::denied(
                            "read-only",
                            "This session is read-only.",
                        ));
                    }
                    let ctx = bus.context().map_err(|_| {
                        StudioError::denied("no-workspace", "Authorization service is unavailable.")
                    })?;
                    let access_str = match access {
                        FsAccess::Read => "read",
                        FsAccess::Write => "write",
                    };
                    ctx.call_service(
                        "cadre.authz",
                        "resolve_retained_root",
                        serde_json::json!({
                            "canonicalRoot": canonical.to_string_lossy(),
                            "access": access_str,
                        }),
                    )
                    .await
                    .map_err(|e| StudioError::denied("no-workspace", &e.to_string()))?;
                    Ok(Workspace {
                        root: canonical.to_string_lossy().into_owned(),
                        role,
                    })
                }
            }
        }
    }
}

pub mod paths {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static WRITE_LOCK: Mutex<()> = Mutex::new(());

    fn plugin_config_path(state_dir: &Path, plugin_id: &str) -> PathBuf {
        state_dir.join(format!("{plugin_id}.json"))
    }

    fn plugin_secrets_path(state_dir: &Path, plugin_id: &str) -> PathBuf {
        state_dir.join(format!("{plugin_id}.secrets.json"))
    }

    pub fn read_plugin_config(
        state_dir: &Path,
        plugin_id: &str,
    ) -> serde_json::Map<String, serde_json::Value> {
        std::fs::read_to_string(plugin_config_path(state_dir, plugin_id))
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|v| match v {
                serde_json::Value::Object(map) => Some(map),
                _ => None,
            })
            .unwrap_or_default()
    }

    pub fn write_plugin_config(
        state_dir: &Path,
        plugin_id: &str,
        values: &BTreeMap<String, String>,
    ) -> std::io::Result<()> {
        let _guard = WRITE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = plugin_config_path(state_dir, plugin_id);
        let mut stored = match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(serde_json::Value::Object(map)) => map,
                _ => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "plugin config is not a JSON object",
                    ))
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
            Err(e) => return Err(e),
        };
        for (key, value) in values {
            if value.is_empty() {
                stored.remove(key);
            } else {
                stored.insert(key.clone(), serde_json::Value::String(value.clone()));
            }
        }
        publish_json(&path, &stored, false)
    }

    pub fn read_plugin_secrets(state_dir: &Path, plugin_id: &str) -> BTreeMap<String, String> {
        std::fs::read_to_string(plugin_secrets_path(state_dir, plugin_id))
            .ok()
            .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn plugin_secret(state_dir: &Path, plugin_id: &str, key: &str) -> Option<String> {
        read_plugin_secrets(state_dir, plugin_id)
            .remove(key)
            .filter(|value| !value.is_empty())
    }

    pub fn write_plugin_secrets(
        state_dir: &Path,
        plugin_id: &str,
        updates: &BTreeMap<String, Option<String>>,
    ) -> std::io::Result<()> {
        let _guard = WRITE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = plugin_secrets_path(state_dir, plugin_id);
        let mut stored = match std::fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str::<BTreeMap<String, String>>(&raw).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "plugin secrets file is not a JSON object",
                )
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e),
        };
        for (key, value) in updates {
            match value {
                Some(v) if !v.is_empty() => {
                    stored.insert(key.clone(), v.clone());
                }
                _ => {
                    stored.remove(key);
                }
            }
        }
        publish_json(&path, &stored, true)
    }

    fn publish_json<T: serde::Serialize>(
        path: &Path,
        value: &T,
        private: bool,
    ) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_vec_pretty(value)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        #[cfg(unix)]
        {
            use std::io::Write as _;
            use std::os::unix::fs::OpenOptionsExt as _;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            if private {
                opts.mode(0o600);
            }
            let mut file = opts.open(&tmp)?;
            file.write_all(&body)?;
            file.sync_all()?;
        }
        #[cfg(not(unix))]
        {
            let _ = private;
            std::fs::write(&tmp, &body)?;
        }
        std::fs::rename(&tmp, path)
    }
}

pub mod node_runtime {
    use std::path::PathBuf;
    use std::sync::Arc;

    use cadre_archive::HttpTransport;
    use sha2::{Digest as _, Sha256};

    #[must_use]
    pub fn lower_hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }

    #[must_use]
    pub fn sha256_hex(bytes: &[u8]) -> String {
        lower_hex(&Sha256::digest(bytes))
    }

    pub struct NodeBinary {
        pub path: PathBuf,
    }

    pub struct ResolvedNode {
        pub node: Option<NodeBinary>,
    }

    pub struct NodeRuntimeStore {
        _state_dir: PathBuf,
        _http: Arc<dyn HttpTransport>,
        bus: Option<Arc<crate::BusClient>>,
    }

    impl NodeRuntimeStore {
        #[must_use]
        pub fn new(state_dir: impl Into<PathBuf>, http: Arc<dyn HttpTransport>) -> Self {
            Self {
                _state_dir: state_dir.into(),
                _http: http,
                bus: None,
            }
        }

        #[must_use]
        pub fn resolve(&self) -> ResolvedNode {
            if let Ok(path) = std::env::var("CADRE_NODE_BIN") {
                if !path.is_empty() {
                    return ResolvedNode {
                        node: Some(NodeBinary {
                            path: PathBuf::from(path),
                        }),
                    };
                }
            }
            ResolvedNode {
                node: Some(NodeBinary {
                    path: PathBuf::from("node"),
                }),
            }
        }

        #[must_use]
        pub fn with_bus(mut self, bus: Arc<crate::BusClient>) -> Self {
            self.bus = Some(bus);
            self
        }

        pub async fn ensure(&self) -> Result<PathBuf, String> {
            if let Some(bus) = &self.bus {
                let ctx = bus.context()?;
                let resp = ctx
                    .call_service("cadre.runtime", "node.ensure", serde_json::json!({}))
                    .await
                    .map_err(|e| e.to_string())?;
                return resp
                    .value
                    .get("executable")
                    .or_else(|| resp.value.get("path"))
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .ok_or_else(|| {
                        "cadre.runtime.node.ensure returned no executable path".to_owned()
                    });
            }
            if let Ok(path) = std::env::var("CADRE_NODE_BIN") {
                if !path.is_empty() {
                    return Ok(PathBuf::from(path));
                }
            }
            Ok(PathBuf::from("node"))
        }
    }
}

pub mod build_execution {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use serde_json::{json, Value};
    use uuid::Uuid;

    pub mod funding {
        use std::path::PathBuf;
        use std::sync::{Arc, Mutex, MutexGuard};

        use uuid::Uuid;

        use crate::gear_zero_allowance::Build;

        #[derive(Clone)]
        pub enum Funding {
            Local(cadre_plugin_orchestration::build_execution::funding::Funding),
            Bus(BusFunding),
        }

        #[derive(Clone)]
        pub struct BusFunding {
            pub bus: Arc<crate::BusClient>,
            pub identity: Build,
            pub project: PathBuf,
            pub title: String,
            pub task: Option<Uuid>,
            pub session: Option<String>,
            pub cwd: PathBuf,
            pub is_agent: bool,
            pub dispatch_lock: Arc<Mutex<()>>,
            pub admissions: Arc<tokio::sync::RwLock<()>>,
        }

        impl Funding {
            #[must_use]
            pub fn identity(&self) -> Build {
                match self {
                    Self::Local(f) => Build {
                        run: f.identity.run,
                        owner: f.identity.owner.clone(),
                        machine: f.identity.machine.clone(),
                    },
                    Self::Bus(f) => f.identity.clone(),
                }
            }

            #[must_use]
            pub fn title(&self) -> &str {
                match self {
                    Self::Local(f) => &f.title,
                    Self::Bus(f) => &f.title,
                }
            }

            #[must_use]
            pub fn project(&self) -> &std::path::Path {
                match self {
                    Self::Local(f) => &f.project,
                    Self::Bus(f) => &f.project,
                }
            }

            pub fn check(&self, admit: bool) -> Result<(), String> {
                match self {
                    Self::Local(f) => f.check(admit),
                    Self::Bus(f) => {
                        let ctx = f.bus.context()?;
                        let params = serde_json::json!({
                            "root": f.cwd.to_string_lossy(),
                            "machineId": f.identity.machine,
                            "owner": f.identity.owner,
                            "session": f.session,
                            "selectedRunId": f.identity.run.to_string(),
                            "isAgent": f.is_agent,
                            "admit": admit,
                        });
                        tokio::task::block_in_place(|| {
                            tokio::runtime::Handle::current().block_on(async {
                                ctx.call_service(
                                    "cadre.game-build.funding",
                                    "funding.check",
                                    params,
                                )
                                .await
                                .map(|_| ())
                                .map_err(|e| e.to_string())
                            })
                        })
                    }
                }
            }

            pub async fn lease(&self) -> Result<tokio::sync::RwLockReadGuard<'_, ()>, String> {
                match self {
                    Self::Local(f) => f.lease().await,
                    Self::Bus(f) => {
                        let guard = f.admissions.read().await;
                        self.check(true)?;
                        Ok(guard)
                    }
                }
            }

            pub fn dispatch_guard(&self) -> MutexGuard<'_, ()> {
                match self {
                    Self::Local(f) => f.dispatch_guard(),
                    Self::Bus(f) => f
                        .dispatch_lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                }
            }
        }
    }

    pub mod router {
        use super::funding::{BusFunding, Funding};
        use super::*;
        use crate::gear_zero_allowance::Build;

        #[derive(Clone)]
        pub enum Router {
            Local(cadre_plugin_orchestration::build_execution::router::Router),
            Bus {
                bus: Arc<crate::BusClient>,
                dispatch_lock: Arc<Mutex<()>>,
                admissions: Arc<tokio::sync::RwLock<()>>,
            },
        }

        impl Router {
            #[must_use]
            pub fn bus(bus: Arc<crate::BusClient>) -> Self {
                Self::Bus {
                    bus,
                    dispatch_lock: Arc::new(Mutex::new(())),
                    admissions: Arc::new(tokio::sync::RwLock::new(())),
                }
            }

            #[cfg(test)]
            #[must_use]
            pub fn local(
                authorizer: cadre_plugin_orchestration::asset_studio::StudioAuthorizer,
                manager: cadre_daemon::SessionManager,
                authority: PathBuf,
            ) -> Self {
                Self::Local(
                    cadre_plugin_orchestration::build_execution::router::Router::new(
                        authorizer, manager, authority,
                    ),
                )
            }

            pub(crate) fn funding_builds(
                &self,
                root: &Path,
                owner: &str,
                machine: &str,
            ) -> Result<Vec<Value>, String> {
                match self {
                    Self::Local(r) => r.funding_builds(root, owner, machine),
                    Self::Bus { bus, .. } => {
                        let ctx = bus.context()?;
                        let params = json!({
                            "root": root.to_string_lossy(),
                            "owner": owner,
                            "machineId": machine,
                        });
                        tokio::task::block_in_place(|| {
                            tokio::runtime::Handle::current().block_on(async {
                                let resp = ctx
                                    .call_service(
                                        "cadre.game-build.funding",
                                        "funding.list",
                                        params,
                                    )
                                    .await
                                    .map_err(|e| e.to_string())?;
                                Ok(resp
                                    .value
                                    .get("builds")
                                    .and_then(Value::as_array)
                                    .cloned()
                                    .unwrap_or_default())
                            })
                        })
                    }
                }
            }

            pub(crate) fn funding(
                &self,
                root: &Path,
                session: Option<&str>,
                owner: &str,
                machine: &str,
                selected: Option<Uuid>,
            ) -> Result<Option<Funding>, String> {
                match self {
                    Self::Local(r) => r
                        .funding(root, session, owner, machine, selected)
                        .map(|opt| opt.map(Funding::Local)),
                    Self::Bus {
                        bus,
                        dispatch_lock,
                        admissions,
                    } => {
                        let ctx = bus.context()?;
                        let params = json!({
                            "root": root.to_string_lossy(),
                            "session": session,
                            "owner": owner,
                            "machineId": machine,
                            "selectedRunId": selected.map(|u| u.to_string()),
                            "isAgent": false,
                        });
                        Self::resolve_bus(bus, dispatch_lock, admissions, ctx, params, false)
                    }
                }
            }

            pub(crate) fn funding_for_agent(
                &self,
                root: &Path,
                session: &str,
                machine: &str,
            ) -> Result<Option<Funding>, String> {
                match self {
                    Self::Local(r) => r
                        .funding_for_agent(root, session, machine)
                        .map(|opt| opt.map(Funding::Local)),
                    Self::Bus {
                        bus,
                        dispatch_lock,
                        admissions,
                    } => {
                        let ctx = bus.context()?;
                        let params = json!({
                            "root": root.to_string_lossy(),
                            "session": session,
                            "machineId": machine,
                            "isAgent": true,
                        });
                        Self::resolve_bus(bus, dispatch_lock, admissions, ctx, params, true)
                    }
                }
            }

            fn resolve_bus(
                bus: &Arc<crate::BusClient>,
                dispatch_lock: &Arc<Mutex<()>>,
                admissions: &Arc<tokio::sync::RwLock<()>>,
                ctx: cadre_plugin_sdk::PluginContext,
                params: Value,
                is_agent: bool,
            ) -> Result<Option<Funding>, String> {
                let resp = tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current().block_on(async {
                        ctx.call_service("cadre.game-build.funding", "funding.resolve", params)
                            .await
                            .map_err(|e| e.to_string())
                    })
                })?;
                let Some(obj) = resp.value.get("funding").filter(|v| !v.is_null()) else {
                    return Ok(None);
                };
                let identity: Build = serde_json::from_value(obj["identity"].clone())
                    .map_err(|e| format!("invalid funding identity: {e}"))?;
                let project = PathBuf::from(obj["project"].as_str().unwrap_or_default());
                let title = obj["title"].as_str().unwrap_or_default().to_owned();
                let task = obj["task"].as_str().and_then(|s| Uuid::parse_str(s).ok());
                let session = obj["session"].as_str().map(str::to_owned);
                let cwd = PathBuf::from(obj["cwd"].as_str().unwrap_or_default());
                Ok(Some(Funding::Bus(BusFunding {
                    bus: Arc::clone(bus),
                    identity,
                    project,
                    title,
                    task,
                    session,
                    cwd,
                    is_agent,
                    dispatch_lock: Arc::clone(dispatch_lock),
                    admissions: Arc::clone(admissions),
                })))
            }
        }
    }
}

/// Shared IPC shim for translating native Plugin IPC v2 `CallRequest`s into `ServicePlugin` calls.
pub use cadre_plugin_orchestration::ipc_shim;

pub fn default_state_dir() -> PathBuf {
    std::env::var_os("CADRE_DAEMON_STATE_DIR")
        .or_else(|| std::env::var_os("CADRE_CONFIG_DIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("cadre-state"))
}

/// Tripo coin-gate client: dispatches `coin.gate.check` over `ServiceBus` (`cadre.tripo.coin-gate`).
pub async fn check_tripo_coin_gate(
    bus: &BusClient,
    params: &Value,
    server: &str,
    account_id: &str,
    context: &cadre_protocol::generated::PluginContextRef,
) -> Result<(), (String, String, bool)> {
    let ctx = bus
        .context()
        .map_err(|e| ("TRIPO_COIN_GATE_ERROR".to_owned(), e, true))?;
    let resp = ctx
        .call_service(
            "cadre.tripo.coin-gate",
            "coin.gate.check",
            json!({
                "params": params,
                "server": server,
                "zeroAccount": account_id,
                "accountId": account_id,
                "context": context,
            }),
        )
        .await;
    match resp {
        Ok(reply) => {
            if reply.value.get("allowed") == Some(&Value::Bool(true)) {
                return Ok(());
            }
            let code = reply
                .value
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("TRIPO_COIN_GATE_DENIED")
                .to_owned();
            let message = reply
                .value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Tripo coin gate did not admit this generation.")
                .to_owned();
            Err((code, message, false))
        }
        Err(err) => {
            // Only allow proceeding when the Service Bus authoritatively reports that
            // `cadre.tripo.coin-gate` has no active provider (plugin not installed/enabled).
            // Every other bus or plugin failure fails closed.
            match err {
                cadre_plugin_sdk::SdkError::HostCall { code, message } => {
                    let absent = code == "SERVICE_NOT_FOUND"
                        || (code == "UNAVAILABLE"
                            && message
                                == "no active provider on the Service Bus serves `cadre.tripo.coin-gate`");
                    if absent {
                        Ok(())
                    } else {
                        let code = if code.is_empty() {
                            "TRIPO_COIN_GATE_ERROR".to_owned()
                        } else {
                            code
                        };
                        Err((code, message, false))
                    }
                }
                other => Err(("TRIPO_COIN_GATE_ERROR".to_owned(), other.to_string(), true)),
            }
        }
    }
}

#[cfg(test)]
pub mod adapters {
    pub fn create_adapter_registry() -> cadre_daemon::AdapterRegistry {
        cadre_daemon::AdapterRegistry::new()
    }
}
