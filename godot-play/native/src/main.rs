//! Native Rust plugin worker for `cadre.godot-play`.
//!
//! Owns Godot 4 engine discovery, project/scene/values inspection, and supervised live game runs
//! on macOS, Linux, and Windows. Publishes `cadre.activity` events for keep-awake coordination and
//! cancels tab runs on `connection.closed`.

pub mod codec;
pub mod runtime;
pub use cadre_plugin_studio_common::godot_discovery;
pub use cadre_plugin_studio_common::godot_projects as projects;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::Duration;

use async_trait::async_trait;
use cadre_plugin_sdk::{
    serve, CallRequest, CallResponse, DeliveredEvent, NativePlugin, PluginContext, PluginError,
    PluginManifestInfo,
};
use cadre_plugin_studio_common::{require_local_owner, StudioError, StudioResult};
use cadre_protocol::generated::PluginContextRef;
use serde_json::{json, Value};

use runtime::Run;

const PLUGIN_ID: &str = "cadre.godot-play";
const SERVICE_ID: &str = "cadre.godot-play.service";
const PROVIDES_ID: &str = "cadre.godot-play";

const METHODS: &[&str] = &[
    "status",
    "project.list",
    "directory.resolve",
    "scene.list",
    "values.read",
    "run.start",
    "run.stop",
    "run.poll",
    "run.attach",
    "run.surface",
    "run.control",
    "run.detach",
];

struct State {
    runs: Mutex<HashMap<String, Arc<Run>>>,
    pending: Mutex<HashMap<uuid::Uuid, (String, Arc<AtomicBool>)>>,
    sweeper: OnceLock<()>,
}

struct PendingAdmission {
    state: Arc<State>,
    id: uuid::Uuid,
    cancelled: Arc<AtomicBool>,
}

impl PendingAdmission {
    fn new(state: Arc<State>, connection: &str) -> Self {
        let id = uuid::Uuid::new_v4();
        let cancelled = Arc::new(AtomicBool::new(false));
        state
            .pending
            .lock()
            .unwrap()
            .insert(id, (connection.into(), Arc::clone(&cancelled)));
        Self {
            state,
            id,
            cancelled,
        }
    }

    fn admitted(&self) -> StudioResult<()> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(StudioError::new(
                "CONNECTION_CLOSED",
                "The game tab disconnected before the operation completed.",
            ));
        }
        Ok(())
    }
}

impl Drop for PendingAdmission {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.state.pending.lock().unwrap().remove(&self.id);
    }
}

struct GodotPlayPlugin {
    state: Arc<State>,
}

fn check_platform() -> StudioResult<()> {
    if !cfg!(any(target_os = "macos", target_os = "linux", windows)) {
        return Err(StudioError::recoverable(
            "PLATFORM_UNSUPPORTED",
            "Godot Play currently supports macOS, Linux, and Windows desktop only.",
        ));
    }
    Ok(())
}

impl GodotPlayPlugin {
    fn new() -> Self {
        Self {
            state: Arc::new(State {
                runs: Mutex::new(HashMap::new()),
                pending: Mutex::new(HashMap::new()),
                sweeper: OnceLock::new(),
            }),
        }
    }

    fn sync_activity(&self, ctx: &PluginContext) {
        let active = self
            .state
            .runs
            .lock()
            .unwrap()
            .values()
            .any(|r| !r.finished());
        let _ = ctx.emit_event("cadre.activity", json!({ "active": active }));
    }

    fn start_sweeper(&self, ctx: PluginContext) {
        self.state.sweeper.get_or_init(|| {
            let weak = Arc::downgrade(&self.state);
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(1));
                loop {
                    interval.tick().await;
                    let Some(state) = weak.upgrade() else {
                        break;
                    };
                    let active = {
                        let mut runs = state.runs.lock().unwrap();
                        for run in runs.values() {
                            if run.expired() {
                                run.cancel();
                            }
                        }
                        runs.retain(|_, run| !run.forgettable());
                        runs.values().any(|r| !r.finished())
                    };
                    let _ = ctx.emit_event("cadre.activity", json!({ "active": active }));
                }
            });
        });
    }

    async fn answer(&self, ctx: &PluginContext, req: &CallRequest) -> StudioResult<Value> {
        require_local_owner(
            req,
            "local-only",
            "Godot Play requires this machine's local desktop connection.",
        )?;
        check_platform()?;
        if !METHODS.contains(&req.method.as_str()) {
            return Err(StudioError::new(
                "UNKNOWN_METHOD",
                "Unknown Godot Play operation.",
            ));
        }
        if !req.can_write {
            return Err(StudioError::denied(
                "owner-required",
                "Only this machine's owner can run Godot Play.",
            ));
        }

        let conn = req.caller.connection_id.as_deref().unwrap_or("");
        let instance = req
            .caller
            .instance_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .unwrap_or(conn);
        if instance.is_empty() {
            return Err(StudioError::new(
                "INSTANCE_REQUIRED",
                "This plugin tab has no instance identity.",
            ));
        }

        let params = if req.params.is_null() {
            json!({})
        } else {
            req.params.clone()
        };
        if !params.is_object() {
            return Err(bad_params());
        }

        let pending = matches!(req.method.as_str(), "run.start" | "run.attach")
            .then(|| PendingAdmission::new(Arc::clone(&self.state), conn));
        if let Some(pending) = &pending {
            pending.admitted()?;
        }

        self.start_sweeper(ctx.clone());
        let root = PathBuf::from(&req.workspace);
        let context_ref = PluginContextRef {
            machine_id: ctx.machine_id().unwrap_or_else(|| "local".into()),
            session_id: req.caller.session_id.clone(),
            workspace_path: Some(req.workspace.clone()),
        };

        let godot_path_setting = req
            .caller
            .settings
            .get("godotPath")
            .and_then(Value::as_str)
            .map(str::to_owned);

        match req.method.as_str() {
            "status" => match projects::engine(godot_path_setting.as_deref()).await {
                Ok((path, version)) => {
                    Ok(json!({ "available": true, "version": version, "executable": path }))
                }
                Err(error) => Ok(json!({ "available": false, "error": error.message })),
            },
            "project.list" => tokio::task::spawn_blocking(move || projects::list_projects(&root))
                .await
                .map_err(|_| internal())?,
            "directory.resolve" => {
                let path = text(&params, "path")?.to_owned();
                tokio::task::spawn_blocking(move || projects::resolve_directory(&root, &path))
                    .await
                    .map_err(|_| internal())?
            }
            "scene.list" => {
                let project = text(&params, "projectId")?.to_owned();
                tokio::task::spawn_blocking(move || projects::list_scenes(&root, &project))
                    .await
                    .map_err(|_| internal())?
            }
            "values.read" => {
                let project_id = text(&params, "projectId")?.to_owned();
                tokio::task::spawn_blocking(move || projects::values(&root, &project_id))
                    .await
                    .map_err(|_| internal())?
            }
            "run.start" => {
                let project_id = text(&params, "projectId")?;
                let project = projects::project(&root, project_id)?;
                let scene = params
                    .get("scenePath")
                    .filter(|v| !v.is_null())
                    .map(|v| v.as_str().ok_or_else(bad_params))
                    .transpose()?;
                let scene = scene
                    .map(|p| projects::contained(&project, p))
                    .transpose()?;
                if scene.as_ref().is_some_and(|p| {
                    !p.is_file()
                        || !matches!(p.extension().and_then(|s| s.to_str()), Some("tscn" | "scn"))
                }) {
                    return Err(bad_params());
                }
                let (engine, _) = projects::engine(godot_path_setting.as_deref()).await?;
                let pending = pending
                    .as_ref()
                    .expect("run.start registers before awaiting");
                pending.admitted()?;

                let snapshot = {
                    let mut runs = self.state.runs.lock().unwrap();
                    pending.admitted()?;
                    if runs.values().any(|r| {
                        r.context == context_ref && r.instance == instance && !r.finished()
                    }) {
                        return Err(StudioError::recoverable(
                            "ALREADY_RUNNING",
                            "Stop this tab's current game before starting another.",
                        ));
                    }
                    runs.retain(|_, r| {
                        !(r.context == context_ref && r.instance == instance && r.finished())
                    });
                    if runs.values().filter(|r| !r.finished()).count() >= 8 {
                        return Err(StudioError::recoverable(
                            "RUN_LIMIT",
                            "Stop an existing game before starting another.",
                        ));
                    }
                    let run = Run::new(
                        &context_ref,
                        instance,
                        conn,
                        &root,
                        project_id,
                        params.get("scenePath").and_then(Value::as_str),
                        1,
                    );
                    let snapshot = run.snapshot();
                    runs.insert(run.id.clone(), Arc::clone(&run));
                    run.launch(engine, project, scene);
                    snapshot
                };
                self.sync_activity(ctx);
                Ok(json!({ "run": snapshot }))
            }
            method => {
                let id = text(&params, "runId")?;
                let run = self
                    .state
                    .runs
                    .lock()
                    .unwrap()
                    .get(id)
                    .cloned()
                    .ok_or_else(|| {
                        StudioError::recoverable(
                            "RUN_GONE",
                            "This game instance is no longer available.",
                        )
                    })?;
                if run.context != context_ref || run.instance != instance || run.root != root {
                    return Err(StudioError::denied(
                        "wrong-instance",
                        "This game belongs to another plugin tab.",
                    ));
                }
                if method == "run.attach" {
                    let _runs = self.state.runs.lock().unwrap();
                    pending
                        .as_ref()
                        .expect("run.attach registers before awaiting")
                        .admitted()?;
                    run.attach(conn)?;
                    return Ok(run.surface());
                }
                let native = run.is_native(conn);
                if matches!(method, "run.control" | "run.surface" | "run.detach") {
                    if !native {
                        return Err(StudioError::denied(
                            "surface-required",
                            "Attach the native view before controlling this game.",
                        ));
                    }
                } else if run.owner != conn {
                    return Err(StudioError::denied(
                        "wrong-connection",
                        "This game belongs to another connection.",
                    ));
                }
                match method {
                    "run.poll" => {
                        Ok(run.poll(params.get("cursor").and_then(Value::as_u64).unwrap_or(0)))
                    }
                    "run.stop" | "run.detach" => {
                        run.stop().await;
                        self.sync_activity(ctx);
                        Ok(json!({ "run": run.snapshot() }))
                    }
                    "run.surface" => Ok(run.surface()),
                    "run.control" => {
                        run.control(&params).await?;
                        Ok(run.surface())
                    }
                    _ => Err(bad_params()),
                }
            }
        }
    }
}

#[async_trait]
impl NativePlugin for GodotPlayPlugin {
    fn info(&self) -> PluginManifestInfo {
        PluginManifestInfo {
            plugin_id: PLUGIN_ID.into(),
            plugin_version: env!("CARGO_PKG_VERSION").into(),
            services: vec![SERVICE_ID.into(), PROVIDES_ID.into()],
            hooks: Vec::new(),
        }
    }

    async fn call(
        &self,
        ctx: &PluginContext,
        req: CallRequest,
    ) -> Result<CallResponse, PluginError> {
        let value = self.answer(ctx, &req).await.map_err(PluginError::from)?;
        Ok(CallResponse::json(value))
    }

    async fn on_event(&self, ctx: &PluginContext, event: DeliveredEvent) {
        if event.topic == "connection.closed" {
            if let Some(conn) = event.payload.get("connectionId").and_then(Value::as_str) {
                for (connection, cancelled) in self.state.pending.lock().unwrap().values() {
                    if connection == conn {
                        cancelled.store(true, Ordering::SeqCst);
                    }
                }
                for run in self.state.runs.lock().unwrap().values() {
                    if run.owner == conn || run.is_native(conn) {
                        run.cancel();
                    }
                }
                self.sync_activity(ctx);
            }
        }
    }
}

fn text<'a>(value: &'a Value, key: &str) -> StudioResult<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .ok_or_else(bad_params)
}

fn bad_params() -> StudioError {
    StudioError::new("INVALID_PARAMS", "The Godot Play request is malformed.")
}

fn internal() -> StudioError {
    StudioError::new("INTERNAL", "Godot Play could not complete the operation.")
}

#[tokio::main]
async fn main() {
    if let Err(err) = serve(GodotPlayPlugin::new()).await {
        eprintln!("[cadre-plugin-godot-play] fatal: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_info_identifies_godot_play_service() {
        let plugin = GodotPlayPlugin::new();
        let info = plugin.info();
        assert_eq!(info.plugin_id, PLUGIN_ID);
        assert_eq!(
            info.services,
            vec![SERVICE_ID.to_owned(), PROVIDES_ID.to_owned()]
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    #[test]
    fn desktop_platform_allows_godot_play_service_and_discovers_projects() {
        check_platform().unwrap();
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("games").join("runner");
        std::fs::create_dir_all(game.join("scenes")).unwrap();
        std::fs::write(
            game.join("project.godot"),
            "config/name=\"Runner\"\nrun/main_scene=\"res://scenes/main.tscn\"\n",
        )
        .unwrap();
        std::fs::write(game.join("scenes/main.tscn"), "[gd_scene format=3]\n").unwrap();

        let listed = projects::list_projects(root.path()).unwrap();
        assert_eq!(listed["projects"][0]["id"], "games/runner");
        let scenes = projects::list_scenes(root.path(), "games/runner").unwrap();
        assert_eq!(scenes["scenes"][0]["path"], "res://scenes/main.tscn");
        assert_eq!(scenes["scenes"][0]["isMain"], true);
    }
}
