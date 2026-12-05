use super::{
    store::{err, now, Quota},
    *,
};
use crate::asset_studio::{StudioAuthorizer, StudioError, StudioResult};
use cadre_fs::{is_relay_connection, requester_of, FsAccess, FsRequester, ReplyContext};
use cadre_protocol::generated::{PluginCall, PluginContextRef, Role};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs::File,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Clone)]
pub struct Router(Arc<Inner>);
#[derive(Clone)]
struct Active {
    id: Uuid,
    cancel: watch::Sender<bool>,
}
struct Inner {
    authorizer: StudioAuthorizer,
    store: Store,
    node: Arc<crate::node_runtime::NodeRuntimeStore>,
    locate: crate::asset_studio::supervisor::ServiceLocator,
    machine: String,
    enabled: AtomicBool,
    generation: AtomicU64,
    active: Mutex<HashMap<String, Active>>,
}
impl Router {
    pub fn new(
        authorizer: StudioAuthorizer,
        store: Store,
        node: Arc<crate::node_runtime::NodeRuntimeStore>,
        locate: crate::asset_studio::supervisor::ServiceLocator,
        machine: String,
    ) -> Self {
        Self(Arc::new(Inner {
            authorizer,
            store,
            node,
            locate,
            machine,
            enabled: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            active: Mutex::new(HashMap::new()),
        }))
    }
    fn check(&self, generation: u64) -> StudioResult<()> {
        if !self.0.enabled.load(Ordering::SeqCst)
            || self.0.generation.load(Ordering::SeqCst) != generation
        {
            return Err(fail("Phone Check is disabled."));
        }
        Ok(())
    }
    pub async fn answer(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        generation: u64,
    ) -> StudioResult<Value> {
        self.check(generation)?;
        if is_relay_connection(ctx.connection_id()) {
            return Err(fail("Hidden playtests need a local owner connection."));
        }
        if !matches!(
            call.contribution_id.as_str(),
            "cadre.phone-check.editor" | "cadre.phone-check.service"
        ) {
            return Err(fail("Unknown Phone Check contribution."));
        }
        let requester = requester_of(ctx);
        let owner_id = requester
            .identity
            .as_ref()
            .map(|identity| identity.user_id.clone())
            .unwrap_or_else(|| "local-owner".into());
        let workspace = self
            .0
            .authorizer
            .resolve_context(&call.context, &requester, FsAccess::Write)
            .await?;
        if workspace.role != Role::Owner {
            return Err(fail("Hidden playtests require the workspace owner."));
        }
        let root = std::fs::canonicalize(&workspace.root).map_err(|e| fail(err(e)))?;
        let root_text = root.to_string_lossy().into_owned();
        let params = call.params.as_ref().cloned().unwrap_or_else(|| json!({}));
        let object = params
            .as_object()
            .ok_or_else(|| fail("Invalid Phone Check parameters."))?;
        let allowed: &[&str] = match call.method.as_str() {
            "start" => &["directory", "entry", "durationMs", "program"],
            "status" | "cancel" => &[],
            "report" => &["id"],
            "frame" => &["receiptId", "frameId"],
            "postbuild.get" => &[],
            "postbuild.set" => &["enabled"],
            _ => return Err(fail("Unknown Phone Check operation.")),
        };
        if object.keys().any(|key| !allowed.contains(&key.as_str())) {
            return Err(fail("Unexpected Phone Check parameter."));
        }
        if call.method == "postbuild.get" {
            return Ok(json!({"enabled":self.postbuild_enabled(&root_text)}));
        }
        if call.method == "postbuild.set" {
            let enabled = params["enabled"]
                .as_bool()
                .ok_or_else(|| fail("Choose whether to run postbuild checks."))?;
            self.0
                .store
                .set_postbuild(&root_text, enabled)
                .map_err(fail)?;
            return Ok(json!({"enabled":enabled}));
        }
        if call.method == "report" {
            let id = Uuid::parse_str(params["id"].as_str().unwrap_or(""))
                .map_err(|_| fail("Invalid report."))?;
            let receipt = self.0.store.hidden_receipt(id).map_err(fail)?;
            if receipt.scope.owner_id != owner_id
                || receipt.scope.project_root != root_text
                || receipt.scope.session_id != call.context.session_id
                || receipt.scope.machine_id != self.0.machine
                || receipt.state != "completed"
            {
                return Err(fail(
                    "This completed report is unavailable in this context.",
                ));
            }
            return report(&receipt).ok_or_else(|| fail("Report unavailable."));
        }
        if call.method == "frame" {
            let id = Uuid::parse_str(params["receiptId"].as_str().unwrap_or(""))
                .map_err(|_| fail("Invalid receipt."))?;
            let frame = Uuid::parse_str(params["frameId"].as_str().unwrap_or(""))
                .map_err(|_| fail("Invalid frame."))?;
            let receipt = self.0.store.hidden_receipt(id).map_err(fail)?;
            if receipt.scope.owner_id != owner_id
                || receipt.scope.project_root != root_text
                || receipt.scope.session_id != call.context.session_id
                || receipt.scope.machine_id != self.0.machine
            {
                return Err(fail("This receipt belongs to another workspace or chat."));
            }
            use base64::Engine;
            return Ok(
                json!({"png":base64::engine::general_purpose::STANDARD.encode(self.0.store.hidden_frame(id,frame).map_err(fail)?)}),
            );
        }
        if call.method == "cancel" {
            let active = self.0.active.lock().unwrap().get(&root_text).cloned();
            let expected = HiddenScope {
                project_root: root_text.clone(),
                owner_id: owner_id.clone(),
                machine_id: self.0.machine.clone(),
                session_id: call.context.session_id.clone(),
            };
            if let Some(active) = active {
                let receipt = self.0.store.hidden_receipt(active.id).map_err(fail)?;
                cancel_owned(&active, &receipt.scope, &expected)?;
            } else if self
                .0
                .store
                .hidden_receipts()
                .map_err(fail)?
                .iter()
                .any(|r| r.scope == expected && matches!(r.state.as_str(), "queued" | "running"))
            {
                return Err(fail(
                    "This check is owned by another daemon. Stop it from that daemon.",
                ));
            }
            return self.status(&root_text, &call.context, &owner_id);
        }
        if call.method != "start" {
            return self.status(&root_text, &call.context, &owner_id);
        }
        let mut program = if let Some(value) = params.get("program") {
            serde_json::from_value(value.clone()).map_err(|_| fail("Invalid playtest program."))?
        } else {
            Program::default()
        };
        // Existing duration choices remain honest partial profiles; the full
        // phase program is the default when no legacy duration is provided.
        if let Some(duration) = params.get("durationMs") {
            let ms = duration
                .as_u64()
                .filter(|n| [15000, 60000, 180000].contains(n))
                .ok_or_else(|| fail("Choose 15, 60 or 180 seconds, or the full phase program."))?;
            let scale = ms as f64 / 195000.0;
            program.opening_ms = (15000.0 * scale).max(1000.0) as u64;
            program.play_ms = (30000.0 * scale).max(1000.0) as u64;
            program.start_ms = (15000.0 * scale).max(1000.0) as u64;
            program.long_ms = (90000.0 * scale).max(1000.0) as u64;
        }
        program.validate().map_err(fail)?;
        let directory = params
            .get("directory")
            .and_then(Value::as_str)
            .unwrap_or("dist")
            .to_owned();
        let entry = params
            .get("entry")
            .and_then(Value::as_str)
            .unwrap_or("index.html")
            .to_owned();
        let file = crate::web_preview::fs_ops::open_dir_nofollow(Path::new(&root))
            .map_err(|e| fail(err(e)))?;
        self.0
            .authorizer
            .resolve_pinned_context(&call.context, &requester, &file)
            .await?;
        let quota = Quota::acquire(&root_text).map_err(fail)?;
        let file = Arc::new(file);
        let copy_file = file.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let copy_cancel = cancelled.clone();
        let inner = Arc::clone(&self.0);
        let capture_requester = requester.clone();
        let runtime = tokio::runtime::Handle::current();
        let capture_job = tokio::task::spawn_blocking(move || {
            let capture = crate::web_preview::Capture::create(
                &copy_file,
                &directory,
                &entry,
                &copy_cancel,
                &|fd| {
                    runtime.block_on(inner.authorizer.authorize_capture_entry(
                        &capture_requester,
                        &copy_file,
                        fd,
                    ))
                },
            );
            (capture, quota)
        });
        let capture = tokio::time::timeout(Duration::from_secs(15), capture_job).await;
        let (capture, quota) = match capture {
            Ok(Ok(value)) => value,
            _ => {
                cancelled.store(true, Ordering::SeqCst);
                return Err(fail("Capture timed out or failed."));
            }
        };
        let capture = capture.map_err(|e| fail(err(e)))?;
        self.0
            .authorizer
            .resolve_pinned_context(&call.context, &requester, &file)
            .await?;
        self.check(generation)?;
        self.start_capture(
            call.context.clone(),
            requester,
            file,
            capture,
            None,
            program,
            quota,
            generation,
        )
        .await?;
        self.status(&root_text, &call.context, &owner_id)
    }
    fn status(&self, root: &str, context: &PluginContextRef, owner: &str) -> StudioResult<Value> {
        let receipts = self.0.store.hidden_receipts().map_err(fail)?;
        let matching: Vec<_> = receipts
            .iter()
            .filter(|r| {
                r.scope.owner_id == owner
                    && r.scope.project_root == root
                    && r.scope.session_id == context.session_id
                    && r.scope.machine_id == self.0.machine
            })
            .collect();
        let latest = matching.first().copied();
        let previous = matching
            .iter()
            .find(|r| r.state == "completed")
            .and_then(|r| report(r));
        if let Some(receipt) = latest {
            let managed_here = self
                .0
                .active
                .lock()
                .unwrap()
                .get(root)
                .is_some_and(|a| a.id == receipt.id);
            let state = &receipt.state;
            return Ok(
                json!({"state":state,"managedHere":managed_here,"id":receipt.id,"startedAt":receipt.started_at,"error":receipt.error,"report":previous,"receipt":receipt}),
            );
        }
        Ok(json!({"state":"idle","report":null}))
    }
    pub(crate) async fn after_build(
        &self,
        context: PluginContextRef,
        requester: FsRequester,
        root: Arc<File>,
        capture: &crate::web_preview::Capture,
        exact: Option<HiddenExactBuild>,
    ) -> StudioResult<Option<Uuid>> {
        let path = crate::web_preview::fs_ops::kernel_path(&root).map_err(|e| fail(err(e)))?;
        let path = path.to_str().ok_or_else(|| fail("Invalid project path."))?;
        if !self.postbuild_enabled(path) {
            return Ok(None);
        }
        // Deduplicate exact successful/active source receipts. Failed attempts
        // remain visible and an explicit subsequent build may retry them.
        if let Some(previous) = self
            .0
            .store
            .hidden_receipts()
            .map_err(fail)?
            .iter()
            .find(|r| {
                r.scope.owner_id
                    == requester
                        .identity
                        .as_ref()
                        .map(|identity| identity.user_id.as_str())
                        .unwrap_or("local-owner")
                    && r.scope.machine_id == self.0.machine
                    && r.scope.project_root == path
                    && r.scope.session_id == context.session_id
                    && r.source.git_commit
                        == exact.as_ref().map(|proof| proof.checkout_head.clone())
                    && r.source.revision == capture.info().revision
                    && matches!(r.state.as_str(), "queued" | "running" | "completed")
            })
        {
            return Ok(Some(previous.id));
        }
        let quota = Quota::acquire(path).map_err(fail)?;
        let duplicate = capture.duplicate().map_err(|e| fail(err(e)))?;
        let generation = self.0.generation.load(Ordering::SeqCst);
        self.start_capture(
            context,
            requester,
            root,
            duplicate,
            exact,
            Program::default(),
            quota,
            generation,
        )
        .await
        .map(Some)
    }
    pub(crate) async fn authorize_receipt(
        &self,
        id: Uuid,
        context: &PluginContextRef,
        requester: &FsRequester,
        root: &File,
    ) -> StudioResult<()> {
        let workspace = self
            .0
            .authorizer
            .resolve_pinned_context(context, requester, root)
            .await?;
        let canonical = std::fs::canonicalize(&workspace.root).map_err(|e| fail(err(e)))?;
        let receipt = self.0.store.hidden_receipt(id).map_err(fail)?;
        let owner = requester
            .identity
            .as_ref()
            .map(|i| i.user_id.as_str())
            .unwrap_or("local-owner");
        if receipt.scope.project_root != canonical.to_string_lossy()
            || receipt.scope.session_id != context.session_id
            || receipt.scope.machine_id != self.0.machine
            || receipt.scope.owner_id != owner
        {
            return Err(fail(
                "This capture belongs to another owner, machine, project or chat.",
            ));
        }
        Ok(())
    }
    pub(crate) fn receipt_capture(&self, id: Uuid) -> StudioResult<crate::web_preview::Capture> {
        self.0.store.hidden_playable(id).map_err(fail)
    }
    pub(crate) fn postbuild_enabled(&self, root: &str) -> bool {
        self.0.enabled.load(Ordering::SeqCst)
            && self.0.store.postbuild_enabled(root).unwrap_or(false)
    }
    #[allow(clippy::too_many_arguments)] // All custody/provenance comes from native callers.
    async fn start_capture(
        &self,
        context: PluginContextRef,
        requester: FsRequester,
        root: Arc<File>,
        capture: crate::web_preview::Capture,
        exact: Option<HiddenExactBuild>,
        program: Program,
        mut quota: Quota,
        generation: u64,
    ) -> StudioResult<Uuid> {
        self.check(generation)?;
        let path = crate::web_preview::fs_ops::kernel_path(&root).map_err(|e| fail(err(e)))?;
        let path = path
            .to_str()
            .ok_or_else(|| fail("Invalid project path."))?
            .to_owned();
        let node = self
            .0
            .node
            .resolve()
            .node
            .ok_or_else(|| fail("Install or configure Node before running Phone Check."))?
            .path;
        let package = (self.0.locate)().ok_or_else(|| {
            fail("Phone Check's browser package is unavailable. Rebuild or reinstall the plugin.")
        })?;
        let id = Uuid::new_v4();
        let info = capture.info();
        if exact.as_ref().is_some_and(|proof| {
            proof.requested_root != path
                || proof.output_revision != info.revision
                || ![40, 64].contains(&proof.checkout_head.len())
                || ![40, 64].contains(&proof.input_tree.len())
                || !proof
                    .checkout_head
                    .bytes()
                    .chain(proof.input_tree.bytes())
                    .all(|b| b.is_ascii_hexdigit())
        }) {
            return Err(fail("Exact build proof does not match this source."));
        }
        let receipt = HiddenReceipt {
            id,
            scope: HiddenScope {
                project_root: path.clone(),
                owner_id: requester
                    .identity
                    .as_ref()
                    .map(|i| i.user_id.clone())
                    .unwrap_or_else(|| "local-owner".into()),
                machine_id: self.0.machine.clone(),
                session_id: context.session_id.clone(),
            },
            source: HiddenSource {
                artifact_id: Uuid::new_v4(),
                origin_root: path.clone(),
                git_commit: exact.as_ref().map(|proof| proof.checkout_head.clone()),
                exact_build: exact,
                revision: info.revision.clone(),
                observed_head: None,
                directory: capture
                    .source_watch()
                    .captured_directory()
                    .map_err(|e| fail(err(e)))?
                    .to_string_lossy()
                    .into_owned(),
                entry: info.entry.clone(),
                files: info.files,
                bytes: info.bytes,
            },
            state: "queued".into(),
            started_at: now(),
            finished_at: None,
            frames: vec![],
            latest_frame: None,
            actions: vec![],
            observations: vec![],
            report: None,
            error: None,
        };
        quota.bind(&self.0.store, id).map_err(fail)?;
        self.0.store.create(&receipt, &capture).map_err(fail)?;
        let (cancel, receiver) = watch::channel(false);
        {
            let mut active = self.0.active.lock().unwrap();
            self.check(generation)?;
            if active.contains_key(&path) {
                return Err(fail("This workspace already has an active check."));
            }
            active.insert(
                path.clone(),
                Active {
                    id,
                    cancel: cancel.clone(),
                },
            );
        }
        let router = self.clone();
        tokio::spawn(async move {
            let monitor_router = router.clone();
            let monitor_cancel = cancel.clone();
            let monitor = tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    if monitor_router.check(generation).is_err()
                        || monitor_router
                            .0
                            .authorizer
                            .resolve_pinned_context(&context, &requester, &root)
                            .await
                            .is_err()
                    {
                        let _ = monitor_cancel.send(true);
                        break;
                    }
                }
            });
            let original = receipt.clone();
            let outcome = super::runner::run(
                router.0.store.clone(),
                receipt,
                capture,
                &node,
                &package.script,
                program,
                quota,
                receiver,
            )
            .await;
            monitor.abort();
            if let Err(error) = outcome {
                if let Ok(mut receipt) = router.0.store.hidden_receipt(id) {
                    if matches!(receipt.state.as_str(), "queued" | "running") {
                        receipt.state = if error == "cancelled" {
                            "cancelled"
                        } else {
                            "failed"
                        }
                        .into();
                        receipt.error = Some(error);
                        receipt.finished_at = Some(now());
                        let _ = router.0.store.update(&receipt);
                    }
                } else {
                    let mut receipt = original;
                    receipt.state = "failed".into();
                    receipt.finished_at = Some(now());
                    let _ = router.0.store.update(&receipt);
                }
            }
            let mut active = router.0.active.lock().unwrap();
            if active.get(&path).is_some_and(|a| a.id == id) {
                active.remove(&path);
            }
        });
        Ok(id)
    }
}
fn report(receipt: &HiddenReceipt) -> Option<Value> {
    let mut value = receipt.report.clone()?;
    value["id"] = json!(receipt.id);
    value["revision"] = json!(receipt.source.revision);
    value["source"] = json!({"directory":receipt.source.directory,"entry":receipt.source.entry});
    value["startedAt"] = json!(receipt.started_at);
    value["durationMs"] = json!(receipt
        .finished_at
        .unwrap_or(receipt.started_at)
        .saturating_sub(receipt.started_at));
    Some(value)
}
fn fail(message: impl Into<String>) -> StudioError {
    StudioError::recoverable("PHONE_CHECK", message)
}
impl Router {
    pub fn generation(&self) -> u64 {
        self.0.generation.load(Ordering::SeqCst)
    }
    pub fn set_enabled(&self, enabled: bool) {
        if self.0.enabled.swap(enabled, Ordering::SeqCst) != enabled {
            self.0.generation.fetch_add(1, Ordering::SeqCst);
        }
        if !enabled {
            for active in self.0.active.lock().unwrap().values() {
                let _ = active.cancel.send(true);
            }
        }
    }
    pub fn store(&self) -> &Store {
        &self.0.store
    }

    /// Internal `cadre.phone-check.playtest@1` ServiceBus methods for sibling plugins
    /// (`cadre.game-preview` postbuild playtests and `cadre.game-build` proof verification).
    pub async fn handle_playtest_bus(&self, method: &str, params: &Value) -> StudioResult<Value> {
        let generation = self.generation();
        self.check(generation)?;
        match method {
            "playtest.receipts.list" => {
                let receipts = self.0.store.hidden_receipts().map_err(fail)?;
                Ok(json!({ "receipts": receipts }))
            }
            "playtest.receipt.get" => {
                let id = params["receiptId"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .ok_or_else(|| fail("Invalid receiptId."))?;
                let receipt = self.0.store.hidden_receipt(id).map_err(fail)?;
                serde_json::to_value(receipt).map_err(|e| fail(e.to_string()))
            }
            "playtest.receipt.frame" => {
                let receipt_id = params["receiptId"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .ok_or_else(|| fail("Invalid receiptId."))?;
                let frame_id = params["frameId"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .ok_or_else(|| fail("Invalid frameId."))?;
                let bytes = self
                    .0
                    .store
                    .hidden_frame(receipt_id, frame_id)
                    .map_err(fail)?;
                use base64::Engine as _;
                Ok(json!({
                    "pngBase64": base64::engine::general_purpose::STANDARD.encode(bytes),
                }))
            }
            "playtest.receipt.verifyPlayable" => {
                let receipt_id = params["receiptId"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .ok_or_else(|| fail("Invalid receiptId."))?;
                let capture = self.0.store.hidden_playable(receipt_id).map_err(fail)?;
                Ok(json!({
                    "ok": true,
                    "revision": capture.info().revision,
                }))
            }
            "playtest.postbuild.enabled" => {
                let workspace = params["workspace"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| fail("Missing workspace."))?;
                Ok(json!({ "enabled": self.postbuild_enabled(workspace) }))
            }
            "playtest.postbuild.trigger" => {
                let req: crate::PostbuildRequest = serde_json::from_value(params.clone())
                    .map_err(|e| fail(format!("Invalid postbuild request: {e}")))?;
                if !self.postbuild_enabled(&req.workspace) {
                    return Ok(json!({ "started": false }));
                }
                let exact: Option<HiddenExactBuild> = req
                    .exact_proof
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|e| fail(format!("Invalid exact proof: {e}")))?;
                let workspace_file =
                    crate::web_preview::fs_ops::open_dir_nofollow(Path::new(&req.workspace))
                        .map(Arc::new)
                        .map_err(|e| fail(err(e)))?;
                let build_root_file =
                    crate::web_preview::fs_ops::open_dir_nofollow(Path::new(&req.build_root))
                        .map(Arc::new)
                        .map_err(|e| fail(err(e)))?;
                let directory = req.directory.clone();
                let entry = req.entry.clone();
                let expected_revision = req.expected_revision.clone();
                let cancelled = Arc::new(AtomicBool::new(false));
                let copy_cancel = cancelled.clone();
                let capture_root = build_root_file.clone();
                let capture_job = tokio::task::spawn_blocking(move || {
                    let confined =
                        crate::web_preview::snapshot::confined_entry_check(&capture_root)?;
                    crate::web_preview::Capture::create(
                        &capture_root,
                        &directory,
                        &entry,
                        &copy_cancel,
                        &confined,
                    )
                });
                let capture = tokio::time::timeout(Duration::from_secs(15), capture_job)
                    .await
                    .map_err(|_| {
                        cancelled.store(true, Ordering::SeqCst);
                        fail("Postbuild capture timed out.")
                    })?
                    .map_err(|_| fail("Postbuild capture task failed."))?
                    .map_err(|e| fail(err(e)))?;
                if capture.info().revision != expected_revision {
                    return Err(fail(
                        "Build output changed before postbuild playtest capture.",
                    ));
                }
                let requester = FsRequester {
                    connection_id: "local::role:owner".into(),
                    identity: req.owner_id.map(|user_id| cadre_fs::CallerIdentity {
                        user_id,
                        name: String::new(),
                    }),
                };
                let context = PluginContextRef {
                    machine_id: self.0.machine.clone(),
                    session_id: req.session_id,
                    workspace_path: Some(req.workspace),
                };
                let id = self
                    .after_build(context, requester, workspace_file, &capture, exact)
                    .await?;
                Ok(json!({ "started": id.is_some(), "receiptId": id }))
            }
            _ => Err(fail("Unknown playtest bus operation.")),
        }
    }
}

fn cancel_owned(active: &Active, actual: &HiddenScope, expected: &HiddenScope) -> StudioResult<()> {
    if actual != expected {
        return Err(fail(
            "This check belongs to another owner, machine, project or chat.",
        ));
    }
    let _ = active.cancel.send(true);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_cannot_cross_chat_owner_machine_or_project_scope() {
        let (sender, receiver) = watch::channel(false);
        let active = Active {
            id: Uuid::new_v4(),
            cancel: sender,
        };
        let actual = HiddenScope {
            project_root: "/project".into(),
            owner_id: "owner".into(),
            machine_id: "machine".into(),
            session_id: Some("chat-a".into()),
        };
        for index in 0..4 {
            let mut requested = actual.clone();
            match index {
                0 => requested.session_id = Some("chat-b".into()),
                1 => requested.owner_id = "other".into(),
                2 => requested.machine_id = "other".into(),
                _ => requested.project_root = "/other".into(),
            };
            assert!(cancel_owned(&active, &actual, &requested).is_err());
            assert!(!*receiver.borrow());
        }
        cancel_owned(&active, &actual, &actual).unwrap();
        assert!(*receiver.borrow());
    }
}
