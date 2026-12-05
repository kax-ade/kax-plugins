//! Owner-local service custody. Public frame replies never contain the origin.
use std::{
    collections::HashMap,
    fs::File,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use cadre_fs::{is_relay_connection, requester_of, FsAccess, FsRequester, ReplyContext};
use cadre_protocol::generated::{PluginCall, PluginContextRef, Role};
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use super::phone::PhoneLink;
use super::{pacing, values, values_file};
use super::{Capture, CaptureInfo, SourceWatch, StaticPreview};
use crate::asset_studio::{StudioAuthorizer, StudioError, StudioResult, Workspace};

mod builds;

pub const PLUGIN_ID: &str = "cadre.game-preview";
const METHODS: &[&str] = &[
    "inspect",
    "pace.inspect",
    "pace.start",
    "pace.poll",
    "pace.cancel",
    "run.start",
    "run.poll",
    "run.stop",
    "run.attach",
    "run.renew",
    "run.detach",
    "phone.start",
    "phone.poll",
    "phone.stop",
    "build.prepare",
    "build.start",
    "build.poll",
    "build.cancel",
    "build.finish",
    "values.prepare",
    "values.save",
];
const NATIVE_ID: &str = "cadre-game-preview-native";
const IO_DEADLINE: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct Router(Arc<Inner>);
struct Inner {
    authorizer: StudioAuthorizer,
    writer_manager: Option<Arc<dyn crate::WorktreeLocker>>,
    postbuild: Option<Arc<dyn crate::PostbuildHook>>,
    builds: Mutex<super::package_build::Registry>,
    build_jobs: Arc<Semaphore>,
    enabled: AtomicBool,
    generation: AtomicU64,
    runs: Mutex<HashMap<String, Arc<Run>>>,
    pending: Mutex<HashMap<uuid::Uuid, (String, Arc<AtomicBool>)>>,
    jobs: Arc<Semaphore>,
    pacing_jobs: Arc<Semaphore>,
    measurements: Mutex<HashMap<String, Arc<PacingRun>>>,
}

struct Admission {
    inner: Arc<Inner>,
    id: uuid::Uuid,
    cancelled: Arc<AtomicBool>,
    overloaded: bool,
}
impl Admission {
    fn new(inner: Arc<Inner>, connection: &str) -> Self {
        let id = uuid::Uuid::new_v4();
        let cancelled = Arc::new(AtomicBool::new(false));
        let overloaded = {
            let mut pending = inner.pending.lock().unwrap();
            if pending.len() >= 32 {
                true
            } else {
                pending.insert(id, (connection.into(), cancelled.clone()));
                false
            }
        };
        Self {
            inner,
            id,
            cancelled,
            overloaded,
        }
    }
    fn check(&self) -> StudioResult<()> {
        if self.overloaded {
            return Err(busy());
        }
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(StudioError::new(
                "CONNECTION_CLOSED",
                "The preview connection closed.",
            ));
        }
        Ok(())
    }
}
impl Drop for Admission {
    fn drop(&mut self) {
        // A discarded request also cancels its blocking capture/check job.
        self.cancelled.store(true, Ordering::SeqCst);
        self.inner.pending.lock().unwrap().remove(&self.id);
    }
}

struct Run {
    id: String,
    context: PluginContextRef,
    instance: String,
    owner: String,
    generation: u64,
    root: Arc<File>,
    info: CaptureInfo,
    source: SourceWatch,
    preview: Mutex<Option<StaticPreview>>,
    native: Mutex<Option<String>>,
    cancelled: Arc<AtomicBool>,
    stale: AtomicBool,
    last_check: Mutex<Option<Instant>>,
    phone: Mutex<Option<PhoneLink>>,
    phone_starting: AtomicBool,
    value_operation: Arc<Semaphore>,
    prepared_values: Mutex<Option<PreparedValues>>,
}
struct PhoneStartGuard(Arc<Run>);
impl Drop for PhoneStartGuard {
    fn drop(&mut self) {
        self.0.phone_starting.store(false, Ordering::SeqCst);
    }
}
struct PacingRun {
    context: PluginContextRef,
    instance: String,
    owner: String,
    generation: u64,
    root: Arc<File>,
    measurement: Arc<pacing::Measurement>,
}
struct PreparedValues {
    token: String,
    snapshot: values::Snapshot,
}
impl Run {
    fn active(&self) -> bool {
        !self.cancelled.load(Ordering::SeqCst)
            && self
                .preview
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|preview| !preview.finished())
    }
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        // Drop signals the HTTP task and active streams immediately.
        self.preview.lock().unwrap().take();
        self.phone.lock().unwrap().take();
    }
    async fn stop(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let phone = self.phone.lock().unwrap().take();
        if let Some(mut phone) = phone {
            phone.stop().await;
        }
        let preview = self.preview.lock().unwrap().take();
        if let Some(mut preview) = preview {
            preview.stop().await;
        }
    }
    fn snapshot(&self) -> Value {
        json!({"id":self.id,"state":if self.active() {"running"} else {"stopped"},
            "capture":self.info,"stale":self.stale.load(Ordering::SeqCst)})
    }
}

impl Router {
    pub fn new(authorizer: StudioAuthorizer) -> Self {
        Self(Arc::new(Inner {
            authorizer,
            writer_manager: None,
            postbuild: None,
            builds: Mutex::default(),
            build_jobs: Arc::new(Semaphore::new(1)),
            enabled: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            runs: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            jobs: Arc::new(Semaphore::new(2)),
            pacing_jobs: Arc::new(Semaphore::new(1)),
            measurements: Mutex::new(HashMap::new()),
        }))
    }
    /// Use the shared fence; an unconfigured router never writes source.
    pub fn with_writer_manager(mut self, manager: Arc<dyn crate::WorktreeLocker>) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("configure before sharing")
            .writer_manager = Some(manager);
        self
    }
    pub fn with_postbuild_hook(mut self, hook: Arc<dyn crate::PostbuildHook>) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("configure before sharing")
            .postbuild = Some(hook);
        self
    }
    fn admitted(&self, generation: u64) -> StudioResult<()> {
        if !self.0.enabled.load(Ordering::SeqCst)
            || generation != self.0.generation.load(Ordering::SeqCst)
        {
            return Err(StudioError::new(
                "PLUGIN_DISABLED",
                "Game Preview was disabled. Open the plugin again.",
            ));
        }
        Ok(())
    }

    async fn authorize(
        &self,
        context: &PluginContextRef,
        requester: FsRequester,
        root: Option<Arc<File>>,
    ) -> StudioResult<Workspace> {
        // Policy resolution also performs filesystem I/O, including fstat on
        // the pinned handle. Keep even stalled authorization off the executor
        // and inside the same retained two-job budget as capture and scans.
        let permit = self
            .0
            .jobs
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        let inner = self.0.clone();
        let context = context.clone();
        let runtime = tokio::runtime::Handle::current();
        let job = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            runtime.block_on(async move {
                if let Some(root) = root {
                    inner
                        .authorizer
                        .resolve_pinned_context(&context, &requester, &root)
                        .await
                } else {
                    inner
                        .authorizer
                        .resolve_context(&context, &requester, FsAccess::Write)
                        .await
                }
            })
        });
        let workspace = tokio::time::timeout(IO_DEADLINE, job)
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())??;
        if workspace.role != Role::Owner {
            return Err(owner_required());
        }
        Ok(workspace)
    }

    async fn answer(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        generation: u64,
        admission: &Admission,
    ) -> StudioResult<Value> {
        self.admitted(generation)?;
        admission.check()?;
        if is_relay_connection(ctx.connection_id()) {
            return Err(StudioError::denied(
                "local-only",
                "Game Preview needs this Mac's local desktop connection.",
            ));
        }
        if call.plugin_id != PLUGIN_ID
            || !matches!(
                call.contribution_id.as_str(),
                "cadre.game-preview.editor" | "cadre.game-preview.service"
            )
            || !METHODS.contains(&call.method.as_str())
        {
            return Err(StudioError::new(
                "UNKNOWN_METHOD",
                "Unknown preview operation.",
            ));
        }
        let instance = call
            .instance_id
            .as_deref()
            .filter(|id| !id.is_empty() && id.len() <= 4096)
            .ok_or_else(bad_params)?;
        let params = call.params.clone().unwrap_or_else(|| json!({}));
        if !params.is_object() {
            return Err(bad_params());
        }

        if call.method.starts_with("build.") {
            return self
                .build_answer(call, &params, ctx, generation, admission)
                .await;
        }
        if call.method.starts_with("pace.") {
            // Bound the whole admission, not each I/O stage independently, so
            // a capture cannot publish a new executable job after the frame's
            // request deadline. Blocking jobs retain their own permits.
            return tokio::time::timeout(
                IO_DEADLINE,
                self.pacing_operation(call, &params, ctx, generation, admission, instance),
            )
            .await
            .map_err(|_| unavailable())?;
        }

        if matches!(call.method.as_str(), "inspect" | "run.start") {
            let workspace = self
                .authorize(&call.context, requester_of(ctx), None)
                .await?;
            if workspace.role != Role::Owner {
                return Err(owner_required());
            }
            admission.check()?;
            self.admitted(generation)?;
            let permit = self
                .0
                .jobs
                .clone()
                .try_acquire_owned()
                .map_err(|_| busy())?;
            // Pin first inside the bounded blocking job, then authorize this
            // exact object. The permit stays owned even if an open syscall stalls.
            let path = workspace.root;
            let open_job = tokio::task::spawn_blocking(move || {
                let root = super::fs_ops::open_dir_nofollow(std::path::Path::new(path.as_str()))
                    .map(Arc::new);
                (root, permit)
            });
            let (root, permit) = tokio::time::timeout(IO_DEADLINE, open_job)
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())?;
            let root = root.map_err(|_| unavailable())?;
            // Return the open job's permit before authorization obtains its
            // own. The copy job acquires another permit below.
            drop(permit);
            self.authorize(&call.context, requester_of(ctx), Some(root.clone()))
                .await?;
            admission.check()?;
            self.admitted(generation)?;
            let permit = self
                .0
                .jobs
                .clone()
                .try_acquire_owned()
                .map_err(|_| busy())?;
            let directory = text(&params, "directory")?.to_owned();
            let entry = text(&params, "entry")?.to_owned();
            let capture_root = root.clone();
            let cancelled = admission.cancelled.clone();
            let inner = Arc::clone(&self.0);
            let requester = requester_of(ctx);
            let runtime = tokio::runtime::Handle::current();
            let capture_job = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                Capture::create(&capture_root, &directory, &entry, &cancelled, &|fd| {
                    runtime.block_on(inner.authorizer.authorize_capture_entry(
                        &requester,
                        &capture_root,
                        fd,
                    ))
                })
            });
            // Timing out releases the request, not a kernel syscall stuck on
            // network/FUSE storage. That job keeps its permit until it exits;
            // at most two such jobs can exist, and no result is published late.
            let capture = tokio::time::timeout(IO_DEADLINE, capture_job)
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())?;
            // Capture may have awaited a long copy. Recheck the handle, grant,
            // context, owner, plugin generation and live connection before publish.
            self.authorize(&call.context, requester_of(ctx), Some(root.clone()))
                .await?;
            admission.check()?;
            self.admitted(generation)?;
            if call.method == "inspect" {
                return Ok(json!({"capture":capture.info()}));
            }
            let info = capture.info().clone();
            let source = capture.source_watch();
            let preview = StaticPreview::start(capture)
                .await
                .map_err(|_| unavailable())?;
            // Binding the listener is asynchronous too. A failed final check
            // drops the unpublished preview and shuts down its HTTP task.
            self.authorize(&call.context, requester_of(ctx), Some(root.clone()))
                .await?;
            let mut runs = self.0.runs.lock().unwrap();
            admission.check()?;
            self.admitted(generation)?;
            runs.retain(|_, run| run.active());
            if runs
                .values()
                .any(|run| run.context == call.context && run.instance == instance)
            {
                return Err(StudioError::recoverable(
                    "ALREADY_RUNNING",
                    "Stop the current preview before reloading.",
                ));
            }
            if runs.len() >= 8 {
                return Err(StudioError::recoverable(
                    "RUN_LIMIT",
                    "Stop an existing preview first.",
                ));
            }
            let run = Arc::new(Run {
                id: uuid::Uuid::new_v4().to_string(),
                context: call.context.clone(),
                instance: instance.into(),
                owner: ctx.connection_id().into(),
                generation,
                root,
                info,
                source,
                preview: Mutex::new(Some(preview)),
                native: Mutex::new(None),
                cancelled: Arc::new(AtomicBool::new(false)),
                stale: AtomicBool::new(false),
                last_check: Mutex::new(None),
                phone: Mutex::new(None),
                phone_starting: AtomicBool::new(false),
                value_operation: Arc::new(Semaphore::new(1)),
                prepared_values: Mutex::new(None),
            });
            let result = json!({"run":run.snapshot()});
            runs.insert(run.id.clone(), run);
            return Ok(result);
        }
        let id = text(&params, "runId")?;
        let run = self
            .0
            .runs
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| {
                StudioError::recoverable("RUN_GONE", "This preview is no longer available.")
            })?;
        if run.context != call.context || run.instance != instance || run.generation != generation {
            return Err(StudioError::denied(
                "wrong-instance",
                "This preview belongs to another tab.",
            ));
        }
        let native_method = matches!(
            call.method.as_str(),
            "run.attach" | "run.renew" | "run.detach" | "values.prepare" | "values.save"
        );
        if native_method {
            // The authenticated loopback owner is the security principal. This
            // marker only separates the dedicated native transport from the tab;
            // it is not proof of a particular executable. The frame bridge must
            // not expose these methods or permit arbitrary plugin.call messages.
            if ctx.connection_id() == run.owner
                || ctx
                    .identity()
                    .is_none_or(|identity| identity.user_id != NATIVE_ID)
                || call.contribution_id != "cadre.game-preview.service"
            {
                return Err(StudioError::denied(
                    "native-required",
                    "This operation needs the native preview connection.",
                ));
            }
        } else if ctx.connection_id() != run.owner {
            return Err(StudioError::denied(
                "wrong-connection",
                "This preview belongs to another connection.",
            ));
        }
        if let Err(error) = self
            .authorize(&run.context, requester_of(ctx), Some(run.root.clone()))
            .await
        {
            // A refused, unbound native-marked caller must not gain a stop
            // operation merely by naming somebody else's run. Only a caller
            // already holding its lifecycle can invalidate it on auth loss.
            if error.code != "PREVIEW_BUSY"
                && (ctx.connection_id() == run.owner
                    || run.native.lock().unwrap().as_deref() == Some(ctx.connection_id()))
            {
                run.cancel();
            }
            return Err(error);
        }
        admission.check()?;
        self.admitted(generation)?;
        // Serialize both lifecycle operations across shutdown and reauthorization;
        // an older Stop must never restore its report over a newer Start.
        let _phone_guard = if matches!(call.method.as_str(), "phone.start" | "phone.stop") {
            if run.phone_starting.swap(true, Ordering::SeqCst) {
                return Err(busy());
            }
            Some(PhoneStartGuard(run.clone()))
        } else {
            None
        };
        if matches!(call.method.as_str(), "values.prepare" | "values.save") {
            if run.native.lock().unwrap().as_deref() != Some(ctx.connection_id()) {
                return Err(owner_required());
            }
            return self
                .values_operation(call, &params, ctx, generation, admission, run)
                .await;
        }
        match call.method.as_str() {
            "phone.start" => {
                if params.as_object().is_none_or(|object| object.len() != 2) {
                    return Err(bad_params());
                }
                let address = text(&params, "address")?
                    .parse()
                    .map_err(|_| bad_params())?;
                if run
                    .phone
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|phone| !phone.finished())
                {
                    return Err(StudioError::recoverable(
                        "ALREADY_RUNNING",
                        "Stop the current phone link first.",
                    ));
                }
                if !run.active() {
                    return Err(unavailable());
                }
                let capture = run
                    .preview
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(StaticPreview::capture)
                    .ok_or_else(unavailable)?;
                let weak = Arc::downgrade(&run);
                let phone = PhoneLink::start(capture, address, move || {
                    weak.upgrade().is_some_and(|run| run.active())
                })
                .await
                .map_err(|_| {
                    StudioError::recoverable(
                        "LAN_UNAVAILABLE",
                        "Could not bind this machine's private LAN address.",
                    )
                })?;
                self.authorize(&run.context, requester_of(ctx), Some(run.root.clone()))
                    .await?;
                let _runs = self.0.runs.lock().unwrap();
                admission.check()?;
                self.admitted(generation)?;
                if !run.active() {
                    return Err(unavailable());
                }
                let result = phone.snapshot();
                *run.phone.lock().unwrap() = Some(phone);
                Ok(json!({"phone":result,"capture":run.info}))
            }
            "phone.poll" => {
                if !run.active() {
                    run.phone.lock().unwrap().take();
                    return Err(unavailable());
                }
                let phone = run.phone.lock().unwrap();
                Ok(json!({"phone":phone.as_ref().map(PhoneLink::snapshot),"capture":run.info}))
            }
            "phone.stop" => {
                let phone = run.phone.lock().unwrap().take();
                let mut phone = phone.ok_or_else(unavailable)?;
                phone.stop().await;
                let result = phone.snapshot();
                self.authorize(&run.context, requester_of(ctx), Some(run.root.clone()))
                    .await?;
                admission.check()?;
                self.admitted(generation)?;
                if run.active() {
                    *run.phone.lock().unwrap() = Some(phone);
                }
                Ok(json!({"phone":result,"capture":run.info}))
            }
            "run.poll" => {
                let (changed, timed_out) = self.check_source(&run, admission).await?;
                admission.check()?;
                self.admitted(generation)?;
                if let Err(error) = self
                    .authorize(&run.context, requester_of(ctx), Some(run.root.clone()))
                    .await
                {
                    if error.code != "PREVIEW_BUSY" {
                        run.cancel();
                    }
                    return Err(error);
                }
                // Serialize final state publication with disconnect/disable.
                let _runs = self.0.runs.lock().unwrap();
                admission.check()?;
                self.admitted(generation)?;
                if timed_out {
                    run.cancel();
                }
                if changed {
                    run.stale.store(true, Ordering::SeqCst);
                }
                Ok(json!({"run":run.snapshot()}))
            }
            "run.stop" => {
                run.stop().await;
                self.stopped_reply(&run, ctx, generation, admission)
            }
            "run.attach" | "run.renew" => {
                let _runs = self.0.runs.lock().unwrap();
                admission.check()?;
                self.admitted(generation)?;
                let mut native = run.native.lock().unwrap();
                if native
                    .as_deref()
                    .is_some_and(|id| id != ctx.connection_id())
                    || (call.method == "run.renew" && native.is_none())
                {
                    return Err(StudioError::denied(
                        "surface-in-use",
                        "Another native view owns this preview.",
                    ));
                }
                let preview = run.preview.lock().unwrap();
                let preview = preview
                    .as_ref()
                    .filter(|preview| preview.refresh_lease())
                    .ok_or_else(unavailable)?;
                *native = Some(ctx.connection_id().into());
                // Only initial native attach receives the bearer URL. Heartbeats
                // and every public poll are safe to relay to the parent controls.
                if call.method == "run.attach" {
                    Ok(json!({"url":preview.url(),"capture":run.info}))
                } else {
                    Ok(json!({"capture":run.info,"stale":run.stale.load(Ordering::SeqCst)}))
                }
            }
            "run.detach" => {
                if run.native.lock().unwrap().as_deref() != Some(ctx.connection_id()) {
                    return Err(owner_required());
                }
                run.stop().await;
                self.stopped_reply(&run, ctx, generation, admission)
            }
            _ => Err(bad_params()),
        }
    }

    async fn values_operation(
        &self,
        call: &PluginCall,
        params: &Value,
        ctx: &dyn ReplyContext,
        generation: u64,
        admission: &Admission,
        run: Arc<Run>,
    ) -> StudioResult<Value> {
        let keys = if call.method == "values.prepare" {
            vec!["runId", "snapshot"]
        } else {
            vec!["runId", "snapshot", "token"]
        };
        if params
            .as_object()
            .is_none_or(|o| o.len() != keys.len() || o.keys().any(|k| !keys.contains(&k.as_str())))
        {
            return Err(bad_params());
        }
        let snapshot: values::Snapshot =
            serde_json::from_value(params["snapshot"].clone()).map_err(|_| bad_params())?;
        snapshot.checked()?;
        let _operation = run
            .value_operation
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        if !run.active() || run.stale.load(Ordering::SeqCst) {
            return Err(StudioError::recoverable(
                "VALUES_STALE",
                "Rebuild and reload this captured game before saving source values.",
            ));
        }
        let manager = self.0.writer_manager.as_ref().ok_or_else(|| {
            StudioError::recoverable(
                "VALUES_CUSTODY_UNAVAILABLE",
                "This daemon cannot coordinate source writes. Temporary controls remain available.",
            )
        })?;
        let workspace = self
            .authorize(&call.context, requester_of(ctx), Some(run.root.clone()))
            .await?;
        if workspace.role != Role::Owner {
            return Err(owner_required());
        }
        let save = call.method == "values.save";
        if save {
            let prepared = run.prepared_values.lock().unwrap().take().ok_or_else(|| {
                StudioError::recoverable(
                    "VALUES_PREVIEW_REQUIRED",
                    "Read the source changes again before saving.",
                )
            })?;
            if text(params, "token")? != prepared.token
                || serde_json::to_vec(&snapshot).ok() != serde_json::to_vec(&prepared.snapshot).ok()
            {
                return Err(StudioError::recoverable(
                    "VALUES_PREVIEW_CHANGED",
                    "The previewed values changed. Read source changes again.",
                ));
            }
        } else {
            run.prepared_values.lock().unwrap().take();
        }
        // The same manager fences both native launches and other exclusive operations.
        let custody=manager.exclusive_worktree(std::path::Path::new(&workspace.root)).await.map_err(|_|StudioError::recoverable("VALUES_BUSY","A native writer or exclusive operation owns this workspace. Stop it before saving source values."))?;
        self.authorize(&call.context, requester_of(ctx), Some(run.root.clone()))
            .await?;
        admission.check()?;
        self.admitted(generation)?;
        let permit = self
            .0
            .jobs
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        let inner = self.0.clone();
        let requester = requester_of(ctx);
        let native = ctx.connection_id().to_owned();
        let cancelled = admission.cancelled.clone();
        let context = call.context.clone();
        let runtime = tokio::runtime::Handle::current();
        let response_run = run.clone();
        let job = tokio::task::spawn_blocking(move || {
            let (_permit, _operation, _custody) = (permit, _operation, custody);
            let authorized = || -> StudioResult<()> {
                let workspace = runtime.block_on(
                    inner
                        .authorizer
                        .resolve_pinned_context(&context, &requester, &run.root),
                )?;
                if workspace.role != Role::Owner {
                    return Err(owner_required());
                }
                Ok(())
            };
            let lifecycle = || {
                authorized()?;
                let _guard = inner.runs.lock().unwrap();
                if cancelled.load(Ordering::SeqCst)
                    || !inner.enabled.load(Ordering::SeqCst)
                    || inner.generation.load(Ordering::SeqCst) != generation
                    || !run.active()
                    || run.stale.load(Ordering::SeqCst)
                    || run.native.lock().unwrap().as_deref() != Some(native.as_str())
                {
                    return Err(StudioError::recoverable("VALUES_CANCELLED","The source operation was cancelled. Read source again; no automatic retry was made."));
                }
                // Admission linearizes here. A later cancellation may race commit;
                // no global router mutex is held across filesystem syscalls.
                Ok(())
            };
            let source = values_file::SourceFile::read(&run.root, &snapshot.source_values)?;
            let (output, changes) = values::prepare(&source.bytes, &snapshot)?;
            if !save {
                lifecycle()?;
                if changes.is_empty() {
                    return Ok(
                        json!({"status":"unchanged","path":snapshot.source_values.path,"changes":[]}),
                    );
                }
                let token = uuid::Uuid::new_v4().to_string();
                let reply = json!({"status":"prepared","token":token,"path":snapshot.source_values.path,"version":snapshot.source_values.version,"changes":changes});
                *run.prepared_values.lock().unwrap() = Some(PreparedValues { token, snapshot });
                return Ok(reply);
            }
            if changes.is_empty() {
                return Err(StudioError::recoverable(
                    "VALUES_PREVIEW_CHANGED",
                    "Source changes no longer match the preview.",
                ));
            }
            let before_commit = || lifecycle();
            let durable = source.replace(&run.root, output.as_bytes(), before_commit, || {
                run.stale.store(true, Ordering::SeqCst);
                run.prepared_values.lock().unwrap().take();
            })?;
            Ok(
                json!({"status":"saved","path":snapshot.source_values.path,"version":values_file::hash(output.as_bytes()),"durable":durable,"stale":true}),
            )
        });
        let result = tokio::time::timeout(IO_DEADLINE, job)
            .await
            .map_err(|_| {
                StudioError::recoverable(
                    "VALUES_COMPLETION_UNKNOWN",
                    "Source save completion is unknown. Read the file before retrying.",
                )
            })?
            .map_err(|_| {
                StudioError::recoverable(
                    "VALUES_COMPLETION_UNKNOWN",
                    "Source operation ended unexpectedly. Read the file before retrying.",
                )
            })?;
        if result.is_ok() {
            let current = async {
                admission.check()?;
                self.admitted(generation)?;
                if !response_run.active()
                    || response_run.native.lock().unwrap().as_deref() != Some(ctx.connection_id())
                {
                    return Err(owner_required());
                }
                let workspace = self
                    .authorize(
                        &call.context,
                        requester_of(ctx),
                        Some(response_run.root.clone()),
                    )
                    .await?;
                if workspace.role != Role::Owner {
                    return Err(owner_required());
                }
                admission.check()?;
                self.admitted(generation)?;
                if !response_run.active()
                    || response_run.native.lock().unwrap().as_deref() != Some(ctx.connection_id())
                {
                    return Err(owner_required());
                }
                Ok(())
            }
            .await;
            if let Err(error) = current {
                response_run.prepared_values.lock().unwrap().take();
                return Err(if save {
                    StudioError::recoverable(
                        "VALUES_COMPLETION_UNKNOWN",
                        "Source save completion is unknown. Read the file before retrying.",
                    )
                } else {
                    error
                });
            }
        }
        result
    }

    fn stopped_reply(
        &self,
        run: &Run,
        ctx: &dyn ReplyContext,
        generation: u64,
        admission: &Admission,
    ) -> StudioResult<Value> {
        admission.check()?;
        self.admitted(generation)?;
        if self.0.authorizer.role_of(&requester_of(ctx)) != Some(Role::Owner) {
            return Err(owner_required());
        }
        Ok(json!({"run":run.snapshot()}))
    }

    async fn pacing_operation(
        &self,
        call: &PluginCall,
        params: &Value,
        ctx: &dyn ReplyContext,
        generation: u64,
        admission: &Admission,
        instance: &str,
    ) -> StudioResult<Value> {
        let starting = matches!(call.method.as_str(), "pace.inspect" | "pace.start");
        let allowed = if call.method == "pace.start" {
            vec!["directory", "revision"]
        } else if starting {
            vec!["directory"]
        } else {
            vec!["measurementId"]
        };
        if params.as_object().is_none_or(|map| {
            map.len() != allowed.len() || map.keys().any(|key| !allowed.contains(&key.as_str()))
        }) {
            return Err(bad_params());
        }
        if !starting {
            let id = text(params, "measurementId")?;
            let run = self
                .0
                .measurements
                .lock()
                .unwrap()
                .get(id)
                .cloned()
                .ok_or_else(|| {
                    StudioError::recoverable(
                        "PACING_GONE",
                        "This measurement is no longer available.",
                    )
                })?;
            if run.context != call.context
                || run.instance != instance
                || run.owner != ctx.connection_id()
                || run.generation != generation
            {
                return Err(owner_required());
            }
            // A caller bound to this exact job can stop its own execution even
            // while a slow filesystem authorization is being rechecked.
            if call.method == "pace.cancel" {
                run.measurement.cancel();
            }
            if let Err(error) = self
                .authorize(&run.context, requester_of(ctx), Some(run.root.clone()))
                .await
            {
                run.measurement.cancel();
                return Err(error);
            }
            admission.check()?;
            self.admitted(generation)?;
            let _runs = self.0.measurements.lock().unwrap();
            admission.check()?;
            self.admitted(generation)?;
            if call.method == "pace.cancel" {
                run.measurement.cancel();
            }
            return Ok(json!({"measurement":run.measurement.snapshot(true)}));
        }
        let workspace = self
            .authorize(&call.context, requester_of(ctx), None)
            .await?;
        let permit = self
            .0
            .jobs
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        let open_job = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            super::fs_ops::open_dir_nofollow(std::path::Path::new(workspace.root.as_str()))
                .map(Arc::new)
        });
        let root = tokio::time::timeout(IO_DEADLINE, open_job)
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
        self.authorize(&call.context, requester_of(ctx), Some(root.clone()))
            .await?;
        admission.check()?;
        self.admitted(generation)?;
        let directory = text(params, "directory")?.to_owned();
        let permit = self
            .0
            .jobs
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        let capture_root = root.clone();
        let cancelled = admission.cancelled.clone();
        let capture_job = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            Capture::project(&capture_root, &directory, &cancelled)
        });
        let capture = tokio::time::timeout(IO_DEADLINE, capture_job)
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
        let targets = pacing::targets(&capture)?;
        self.authorize(&call.context, requester_of(ctx), Some(root.clone()))
            .await?;
        admission.check()?;
        self.admitted(generation)?;
        if call.method == "pace.inspect" {
            return Ok(
                json!({"capture":capture.info(),"targets":targets,"profiles":pacing::PROFILES,"capSeconds":pacing::CAP,"seed":pacing::SEED,"source":"authored-targets"}),
            );
        }
        if text(params, "revision")? != capture.info().revision {
            return Err(StudioError::recoverable(
                "PACING_CHANGED",
                "The project changed. Inspect and confirm its new revision.",
            ));
        }
        if !capture.assets.contains_key("pace_bot.gd") {
            return Err(StudioError::recoverable(
                "PACING_UNAVAILABLE",
                "This project needs its own res://pace_bot.gd bot.",
            ));
        }
        let permit = self
            .0
            .pacing_jobs
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        let run = Arc::new(PacingRun {
            context: call.context.clone(),
            instance: instance.into(),
            owner: ctx.connection_id().into(),
            generation,
            root,
            measurement: pacing::Measurement::new(),
        });
        {
            let mut runs = self.0.measurements.lock().unwrap();
            admission.check()?;
            self.admitted(generation)?;
            runs.retain(|_, run| !run.measurement.done() || !run.measurement.expired());
            if runs.len() >= 8 {
                return Err(busy());
            }
            runs.insert(run.measurement.id.clone(), run.clone());
        }
        let response = json!({"measurement":run.measurement.snapshot(false)});
        let router = self.clone();
        let requester = requester_of(ctx);
        let jobs = self.0.jobs.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let execute = async {
                pacing::execute(capture, targets, run.measurement.cancelled.clone(), jobs).await
            };
            let guard = async {
                loop {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    router
                        .authorize(&run.context, requester.clone(), Some(run.root.clone()))
                        .await?;
                }
            };
            let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
            let result = tokio::select! {
                result = execute => result,
                result = guard => result,
                result = router.pacing_liveness(&run, &requester) => result,
                _ = tokio::time::sleep_until(deadline) => Err(StudioError::recoverable("PACING_TIMEOUT", "Measurement exceeded its 90 second wall limit.")),
            };
            let result = router
                .final_pacing_result(&run, &requester, result, deadline)
                .await;
            run.measurement.finish(result);
        });
        Ok(response)
    }

    async fn pacing_liveness(
        &self,
        run: &PacingRun,
        requester: &FsRequester,
    ) -> StudioResult<Value> {
        // This check stays independent of any suspended filesystem work.
        loop {
            self.check_pacing_liveness(run, requester)?;
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn check_pacing_liveness(&self, run: &PacingRun, requester: &FsRequester) -> StudioResult<()> {
        if run.measurement.cancelled.load(Ordering::SeqCst)
            || run.measurement.expired()
            || self.admitted(run.generation).is_err()
            || self.0.authorizer.role_of(requester) != Some(Role::Owner)
        {
            run.measurement.cancel();
            return Err(StudioError::recoverable(
                "CANCELLED",
                "Measurement cancelled or its authority ended.",
            ));
        }
        Ok(())
    }

    async fn final_pacing_result(
        &self,
        run: &PacingRun,
        requester: &FsRequester,
        result: StudioResult<Value>,
        deadline: tokio::time::Instant,
    ) -> StudioResult<Value> {
        // Failed/cancelled work has no private result to disclose and must
        // release its process slot without another filesystem authorization.
        let value = result?;
        let authorize = async {
            self.authorize(&run.context, requester.clone(), Some(run.root.clone()))
                .await?;
            self.check_pacing_liveness(run, requester)?;
            Ok(value)
        };
        tokio::select! {
            biased;
            result = self.pacing_liveness(run, requester) => result,
            _ = tokio::time::sleep_until(deadline) => Err(StudioError::recoverable("PACING_TIMEOUT", "Measurement exceeded its 90 second wall limit.")),
            result = authorize => result,
        }
    }

    async fn check_source(
        &self,
        run: &Arc<Run>,
        admission: &Admission,
    ) -> StudioResult<(bool, bool)> {
        if !run.active() || run.stale.load(Ordering::SeqCst) {
            return Ok((false, false));
        }
        let permit = {
            let mut checked = run.last_check.lock().unwrap();
            if checked.is_some_and(|at| at.elapsed() < Duration::from_secs(5)) {
                return Ok((false, false));
            }
            let permit = self
                .0
                .jobs
                .clone()
                .try_acquire_owned()
                .map_err(|_| busy())?;
            *checked = Some(Instant::now());
            permit
        };
        let source = run.source.clone();
        let cancelled = admission.cancelled.clone();
        let run_cancelled = run.cancelled.clone();
        let job = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            source.changed_for_request(&run_cancelled, &cancelled)
        });
        let changed = tokio::time::timeout(IO_DEADLINE, job).await;
        // Return observations only; the caller reauthorizes before publishing
        // stale state or cancelling a timed-out run.
        Ok((!matches!(changed, Ok(Ok(Ok(false)))), changed.is_err()))
    }
    pub fn generation(&self) -> u64 {
        self.0.generation.load(Ordering::SeqCst)
    }
    pub fn set_enabled(&self, enabled: bool) {
        if self.0.enabled.swap(enabled, Ordering::SeqCst) != enabled {
            self.0.generation.fetch_add(1, Ordering::SeqCst);
            if !enabled {
                self.0.builds.lock().unwrap().cancel_connection(None);
                for (_, cancelled) in self.0.pending.lock().unwrap().values() {
                    cancelled.store(true, Ordering::SeqCst);
                }
                for run in self.0.runs.lock().unwrap().values() {
                    run.cancel();
                }
                for run in self.0.measurements.lock().unwrap().values() {
                    run.measurement.cancel();
                }
            }
        }
    }
    pub fn on_disconnect(&self, connection: &str) {
        self.0
            .builds
            .lock()
            .unwrap()
            .cancel_connection(Some(connection));
        for (owner, cancelled) in self.0.pending.lock().unwrap().values() {
            if crate::same_connection(owner, connection) {
                cancelled.store(true, Ordering::SeqCst);
            }
        }
        for run in self.0.measurements.lock().unwrap().values() {
            if crate::same_connection(&run.owner, connection) {
                run.measurement.cancel();
            }
        }
        for run in self.0.runs.lock().unwrap().values() {
            if crate::same_connection(&run.owner, connection)
                || run
                    .native
                    .lock()
                    .unwrap()
                    .as_deref()
                    .is_some_and(|native| crate::same_connection(native, connection))
            {
                run.cancel();
            }
        }
    }
    pub async fn call_ipc(&self, call: &PluginCall, ctx: &dyn ReplyContext) -> StudioResult<Value> {
        let admission = Admission::new(self.0.clone(), ctx.connection_id());
        let generation = self.generation();
        self.answer(call, ctx, generation, &admission).await
    }
}

fn text<'a>(params: &'a Value, key: &str) -> StudioResult<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 4096 && !s.contains('\0'))
        .ok_or_else(bad_params)
}
fn bad_params() -> StudioError {
    StudioError::new("INVALID_PARAMS", "The preview request is malformed.")
}
fn owner_required() -> StudioError {
    StudioError::denied(
        "owner-required",
        "This preview needs the local machine owner.",
    )
}
fn busy() -> StudioError {
    StudioError::recoverable(
        "PREVIEW_BUSY",
        "Another preview inspection is busy. Try again shortly.",
    )
}
fn unavailable() -> StudioError {
    StudioError::recoverable(
        "PREVIEW_UNAVAILABLE",
        "The built preview is unavailable or no longer satisfies the capture limits.",
    )
}
