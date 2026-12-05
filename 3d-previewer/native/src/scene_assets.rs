//! Saved Godot visuals, exported from a script-free private resource snapshot.
use crate::{
    asset_studio::{StudioAuthorizer, StudioError, StudioResult},
    godot_play::projects,
};
use cadre_fs::{is_relay_connection, requester_of, FsAccess, ReplyContext};
use cadre_protocol::generated::{PluginCall, Role};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

pub const PLUGIN_ID: &str = "cadre.3d-previewer";
/// The 3D Previewer's Godot helper, staged by `build.rs` from `plugins/`. **Empty** in a daemon
/// built without the private plugins submodule (#740), and a scene preview is then refused.
const HELPER: &str = include_str!("../../scene-assets.gd");
const MAX_BYTES: usize = 128 * 1024 * 1024;
const METHODS: &[&str] = &[
    "scene.list",
    "scene.preview",
    "scene.cancel",
    "scene.groups",
    "scene.group.save",
];
#[derive(Clone)]
pub struct Router(Arc<Inner>);
struct Inner {
    authorizer: StudioAuthorizer,
    state: PathBuf,
    enabled: AtomicBool,
    generation: AtomicU64,
    #[allow(clippy::type_complexity)] // read in place; an alias would name a one-use type
    pending: Mutex<HashMap<String, (String, String, Arc<AtomicBool>)>>,
    serial: tokio::sync::Semaphore,
    blender: crate::blender_tools::Results,
    editors: crate::blender_tools::editors::Editors,
    programs: crate::blender_tools::programs::Programs,
    #[cfg(all(test, target_os = "macos"))]
    program_probe_seconds: u64,
    #[cfg(all(test, target_os = "macos"))]
    after_program_probe: Mutex<Option<Arc<tests::ProgramProbePause>>>,
    installer: crate::blender_tools::installer::Toolchains,
    install_commit: Mutex<()>,
    #[allow(clippy::type_complexity)]
    // The exact authenticated operation tuple stays local to this router.
    install_pending: Mutex<HashMap<String, (String, String, String, Arc<AtomicBool>)>>,
}
struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn error(message: impl Into<String>) -> StudioError {
    StudioError::recoverable("SCENE_ASSET", message.into())
}
fn io(e: impl std::fmt::Display) -> StudioError {
    error(e.to_string())
}
fn text<'a>(p: &'a Value, key: &str) -> StudioResult<&'a str> {
    p[key]
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= 4096)
        .ok_or_else(|| error(format!("Missing {key}")))
}
fn hash(bytes: &[u8]) -> String {
    crate::node_runtime::sha256_hex(bytes)
}
fn write(path: &Path, bytes: impl AsRef<[u8]>) -> StudioResult<()> {
    use std::io::Write;
    let temporary = path.with_file_name(format!(".{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(io)?;
        file.write_all(bytes.as_ref()).map_err(io)?;
        std::fs::rename(&temporary, path).map_err(io)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

fn group_record(
    params: &Value,
    nodes: &Value,
    fingerprint: &str,
    previous: Option<&Value>,
) -> StudioResult<Value> {
    let mut group = json!({"name":text(params, "name")?,"nodes":nodes,"fingerprint":fingerprint});
    if let Some(category) = params
        .get("category")
        .or_else(|| previous.and_then(|g| g.get("category")))
    {
        if !category.as_str().is_some_and(|s| {
            matches!(
                s,
                "vegetation" | "props" | "architecture" | "terrain" | "unorganized"
            )
        }) {
            return Err(error("Invalid asset category"));
        }
        group["category"] = category.clone();
    }
    Ok(group)
}

fn read_json(path: &Path) -> StudioResult<Value> {
    let metadata = std::fs::symlink_metadata(path).map_err(io)?;
    if !metadata.is_file() || metadata.len() > 8 * 1024 * 1024 {
        return Err(error("Invalid scene metadata file"));
    }
    serde_json::from_slice(&std::fs::read(path).map_err(io)?).map_err(io)
}
fn directory(root: &Path, relative: &str) -> StudioResult<PathBuf> {
    // Check each existing component before creating a descendant (including .cadre symlinks).
    let root = root.canonicalize().map_err(io)?;
    let mut path = root.clone();
    for component in Path::new(relative).components() {
        if !matches!(component, std::path::Component::Normal(_)) {
            return Err(error("Invalid cache path"));
        }
        path.push(component);
        if !path.exists() {
            std::fs::create_dir(&path).map_err(io)?;
        }
        path = path.canonicalize().map_err(io)?;
        if !path.starts_with(&root) {
            return Err(error("Cache directory leaves the workspace"));
        }
    }
    Ok(path)
}

impl Router {
    pub fn new(authorizer: StudioAuthorizer, state: PathBuf) -> Self {
        Self(Arc::new(Inner {
            authorizer,
            blender: crate::blender_tools::Results::new(state.clone()),
            editors: crate::blender_tools::editors::Editors::new(state.clone()),
            programs: crate::blender_tools::programs::Programs::new(state.clone()),
            #[cfg(all(test, target_os = "macos"))]
            program_probe_seconds: crate::blender_tools::PROBE_TIMEOUT_SECONDS,
            #[cfg(all(test, target_os = "macos"))]
            after_program_probe: Mutex::new(None),
            installer: crate::blender_tools::installer::Toolchains::new(state.clone()),
            install_commit: Mutex::new(()),
            install_pending: Mutex::new(HashMap::new()),
            state,
            enabled: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            pending: Mutex::new(HashMap::new()),
            serial: tokio::sync::Semaphore::new(1),
        }))
    }
    fn admitted(&self, generation: u64, cancelled: &AtomicBool) -> StudioResult<()> {
        if cancelled.load(Ordering::SeqCst)
            || !self.0.enabled.load(Ordering::SeqCst)
            || generation != self.0.generation.load(Ordering::SeqCst)
        {
            Err(error("Scene task cancelled; refresh to retry"))
        } else {
            Ok(())
        }
    }
    async fn editor_authorized(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        root: &Path,
        root_key: &str,
        generation: u64,
        cancelled: &AtomicBool,
    ) -> StudioResult<()> {
        self.admitted(generation, cancelled)?;
        let current = self
            .0
            .authorizer
            .resolve_context(&call.context, &requester_of(ctx), FsAccess::Write)
            .await?;
        if current.role != Role::Owner
            || PathBuf::from(current.root).canonicalize().map_err(io)? != root
        {
            return Err(error("Workspace permission changed."));
        }
        #[cfg(unix)]
        let physical = {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::metadata(root).map_err(io)?;
            (meta.dev(), meta.ino())
        };
        #[cfg(windows)]
        let physical = {
            let id = cadre_daemon_support::win_fs::physical_identity(root).map_err(io)?;
            (id.volume, id.file_id)
        };
        #[cfg(not(any(unix, windows)))]
        let physical = (0u64, 0u64);
        if serde_json::to_string(&(physical, hash(root.as_os_str().as_encoded_bytes())))
            .map_err(io)?
            != root_key
        {
            return Err(error(
                "The workspace directory changed during Blender editing.",
            ));
        }
        self.admitted(generation, cancelled)
    }
    async fn answer(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        generation: u64,
        cancelled: Arc<AtomicBool>,
    ) -> StudioResult<Value> {
        self.admitted(generation, &cancelled)?;
        if is_relay_connection(ctx.connection_id()) || !cfg!(any(target_os = "macos", windows)) {
            return Err(StudioError::new(
                "LOCAL_MAC_REQUIRED",
                if call.method.starts_with("blender.") {
                    "Fixed Blender tools require a local desktop connection"
                } else {
                    "Godot scene assets require a local desktop connection"
                },
            ));
        }
        if call.plugin_id != PLUGIN_ID
            || !matches!(
                call.contribution_id.as_str(),
                "cadre.3d-previewer.editor" | "cadre.3d-previewer.service"
            )
            || !(METHODS.contains(&call.method.as_str())
                || crate::blender_tools::METHODS.contains(&call.method.as_str()))
        {
            return Err(error("Unknown scene operation"));
        }
        let instance = call
            .instance_id
            .as_deref()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| error("Missing plugin tab identity"))?;
        let workspace = self
            .0
            .authorizer
            .resolve_context(&call.context, &requester_of(ctx), FsAccess::Write)
            .await?;
        if workspace.role != Role::Owner {
            return Err(StudioError::new(
                "OWNER_REQUIRED",
                if call.method.starts_with("blender.") {
                    "Blender tools require the local workspace owner"
                } else {
                    "Scene extraction requires the local workspace owner"
                },
            ));
        }
        let root = PathBuf::from(&workspace.root).canonicalize().map_err(io)?;
        let p = call.params.clone().unwrap_or_else(|| json!({}));
        if !p.is_object() {
            return Err(error("Invalid scene parameters"));
        }
        if matches!(call.method.as_str(), "scene.cancel" | "blender.cancel") {
            let _gate = self.0.install_commit.lock().unwrap();
            for (connection, tab, flag) in self.0.pending.lock().unwrap().values() {
                if connection == ctx.connection_id()
                    && tab == instance
                    && !Arc::ptr_eq(flag, &cancelled)
                {
                    flag.store(true, Ordering::SeqCst);
                }
            }
            return Ok(json!({"cancelled":true}));
        }
        let install_scope =
            serde_json::to_string(&(ctx.connection_id(), instance, &call.context)).map_err(io)?;
        // Read progress before acquiring the work semaphore held by the transfer it describes.
        if call.method == "blender.program.installation" {
            return self
                .0
                .installer
                .info(&install_scope, p["operationId"].as_str());
        }
        let _permit = self.0.serial.acquire().await.map_err(io)?;
        self.admitted(generation, &cancelled)?;
        let current = self
            .0
            .authorizer
            .resolve_context(&call.context, &requester_of(ctx), FsAccess::Write)
            .await?;
        if current.role != Role::Owner
            || PathBuf::from(current.root).canonicalize().map_err(io)? != root
        {
            return Err(error("Workspace permission changed"));
        }
        if call.method == "scene.list" {
            let projects = projects::list_projects(&root)?;
            let mut scenes = Vec::new();
            for project in projects["projects"].as_array().unwrap() {
                let id = project["id"].as_str().unwrap();
                for mut scene in projects::list_scenes(&root, id)?["scenes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .cloned()
                {
                    scene["projectId"] = json!(id);
                    scenes.push(scene);
                    if scenes.len() > 200 {
                        break;
                    }
                }
                if scenes.len() > 200 {
                    break;
                }
            }
            let truncated = scenes.len() > 200;
            scenes.truncate(200);
            return Ok(json!({"scenes": scenes,"truncated":truncated}));
        }
        if call.method.starts_with("blender.") {
            use crate::blender_tools as blender;
            #[cfg(unix)]
            let root_identity = std::fs::metadata(&root).map_err(io)?;
            #[cfg(unix)]
            let physical = {
                use std::os::unix::fs::MetadataExt;
                (root_identity.dev(), root_identity.ino())
            };
            #[cfg(windows)]
            let physical = {
                let id = cadre_daemon_support::win_fs::physical_identity(&root).map_err(io)?;
                (id.volume, id.file_id)
            };
            #[cfg(not(any(unix, windows)))]
            let physical = (0u64, 0u64);
            let root_key = serde_json::to_string(&(
                physical,
                blender::hash(root.as_os_str().as_encoded_bytes()),
            ))
            .map_err(io)?;
            let scope = serde_json::to_string(&(ctx.connection_id(), instance)).map_err(io)?;
            if call.method == "blender.program.discover" {
                return self.0.programs.discover();
            }
            if call.method == "blender.program.reset" {
                return self.0.programs.reset(&p);
            }
            if call.method == "blender.program.install" {
                if call.contribution_id != "cadre.3d-previewer.editor" {
                    return Err(error(
                        "Install official Blender from its owner-confirmed program controls.",
                    ));
                }
                if !cfg!(any(
                    all(target_os = "macos", target_arch = "aarch64"),
                    all(windows, target_arch = "x86_64")
                )) {
                    return Err(error(
                        "Official Blender installation requires Apple Silicon macOS or Windows x64.",
                    ));
                }
                let operation = text(&p, "operationId")?;
                let registered = self
                    .0
                    .install_pending
                    .lock()
                    .unwrap()
                    .get(operation)
                    .is_some_and(|(_, _, _, flag)| Arc::ptr_eq(flag, &cancelled));
                if !registered {
                    return Err(error(
                        "The original installation operation is no longer admitted.",
                    ));
                }
                let mut install = {
                    let _gate = self.0.install_commit.lock().unwrap();
                    self.admitted(generation, &cancelled)?;
                    self.0.installer.begin(&p, &install_scope)?
                };
                let router = self.clone();
                let flag = cancelled.clone();
                let deadline = std::time::Instant::now() + Duration::from_secs(2400);
                let check: Arc<dyn Fn() -> StudioResult<()> + Send + Sync> = Arc::new(move || {
                    router.admitted(generation, &flag)?;
                    if std::time::Instant::now() > deadline {
                        return Err(error(
                            "Official Blender installation exceeded its total time limit.",
                        ));
                    }
                    Ok(())
                });
                let result = async {
                    let preparation = async {
                        install.download(check.as_ref()).await?;
                        self.editor_authorized(call, ctx, &root, &root_key, generation, &cancelled)
                            .await?;
                        install.mount_copy(check.clone()).await?;
                        self.editor_authorized(call, ctx, &root, &root_key, generation, &cancelled)
                            .await?;
                        install.probe(check.as_ref()).await
                    }
                    .await;
                    // Cleanup is supervised and independent of request cancellation.
                    let cleanup = install.detach().await;
                    match (preparation, cleanup) {
                        (Err(task), Err(cleanup)) => {
                            return Err(error(format!(
                                "{} Cleanup also requires attention: {}",
                                task.message, cleanup.message
                            )))
                        }
                        (Err(task), _) => return Err(task),
                        (_, Err(cleanup)) => return Err(cleanup),
                        (Ok(()), Ok(())) => {}
                    }
                    self.editor_authorized(call, ctx, &root, &root_key, generation, &cancelled)
                        .await?;
                    let _commit = self.0.install_commit.lock().unwrap();
                    install.publish(check.as_ref())
                }
                .await;
                install.finish(&result);
                return result;
            }
            if call.method == "blender.editor.storage" {
                return self.0.editors.storage();
            }
            if call.method == "blender.editor.forgetStored" {
                return self.0.editors.forget_stored(&p);
            }
            if call.method == "blender.editor.history" {
                return self.0.editors.history(
                    &root_key,
                    if p.get("expectedGameId").is_some() {
                        text(&p, "expectedGameId")?
                    } else {
                        ""
                    },
                );
            }
            if call.method == "blender.editor.saves" {
                return self
                    .0
                    .editors
                    .saves(&root_key, call.context.session_id.as_deref(), &p);
            }
            if call.method == "blender.editor.bindChat" {
                return self
                    .0
                    .editors
                    .bind_chat(&root_key, call.context.session_id.as_deref(), &p);
            }
            if call.method == "blender.editor.dismissSave" {
                return self.0.editors.dismiss_save(
                    &root_key,
                    call.context.session_id.as_deref(),
                    &p,
                );
            }
            if call.method == "blender.editor.closeSave" {
                return self.0.blender.close_save_review(
                    &root_key,
                    call.context.session_id.as_deref(),
                    &root,
                    &p,
                    |status| {
                        self.0.editors.close_save(
                            &root_key,
                            call.context.session_id.as_deref(),
                            &p,
                            status,
                        )
                    },
                );
            }
            if call.method == "blender.editor.forget" {
                return self.0.editors.forget(&root_key, &p);
            }
            if matches!(
                call.method.as_str(),
                "blender.page"
                    | "blender.discard"
                    | "blender.history"
                    | "blender.restore"
                    | "blender.forget"
                    | "blender.imported"
                    | "blender.importing"
                    | "blender.bindIntent"
                    | "blender.bindingEnded"
                    | "blender.importEnded"
                    | "blender.storage"
                    | "blender.forgetStored"
            ) {
                if matches!(
                    call.method.as_str(),
                    "blender.restore"
                        | "blender.page"
                        | "blender.importing"
                        | "blender.imported"
                        | "blender.importEnded"
                        | "blender.bindIntent"
                        | "blender.bindingEnded"
                ) {
                    self.0.blender.authorize_save_result(
                        &root_key,
                        call.context.session_id.as_deref(),
                        &p,
                    )?;
                }
                return self
                    .0
                    .blender
                    .call(&root_key, &scope, generation, &call.method, &p, &root);
            }
            if call.method == "blender.run" {
                self.0.blender.admit()?;
            }
            if call.method == "blender.program.select" {
                text(&p, "executable")?;
                self.0.programs.check(&p)?;
            }
            let engine = blender::executable(&p)?;
            let program_identity = if call.method == "blender.program.select" {
                Some(blender::programs::identity(&engine)?)
            } else {
                None
            };
            std::fs::create_dir_all(&self.0.state).map_err(io)?;
            let scratch = tempfile::tempdir_in(&self.0.state).map_err(io)?;
            let check = || self.admitted(generation, &cancelled);
            #[cfg(all(test, target_os = "macos"))]
            let version = blender::probe_with_timeout(
                &engine,
                scratch.path(),
                self.0.program_probe_seconds,
                &check,
            )
            .await?;
            #[cfg(not(all(test, target_os = "macos")))]
            let version = blender::probe(&engine, scratch.path(), &check).await?;
            if call.method == "blender.program.select" {
                #[cfg(all(test, target_os = "macos"))]
                tests::pause_after_program_probe(&self.0.after_program_probe).await;
                self.editor_authorized(call, ctx, &root, &root_key, generation, &cancelled)
                    .await?;
                if program_identity.as_ref() != Some(&blender::programs::identity(&engine)?) {
                    return Err(error(
                        "Blender changed during its version check. Check it again explicitly.",
                    ));
                }
                return self.0.programs.select(&p, &engine, &version);
            }
            if call.method == "blender.probe" {
                return Ok(
                    json!({"version":version,"executable":engine,"operations":["simplify","repair","fit"],"notice":"Runs with your OS access. Fixed static-mesh tools only; no isolation or automatic installation."}),
                );
            }
            if call.method == "blender.editor.reopen" {
                self.editor_authorized(call, ctx, &root, &root_key, generation, &cancelled)
                    .await?;
                let editor = self.0.editors.reopen(&root_key, &p)?;
                let document = self.0.editors.path(text(&editor, "id")?)?;
                blender::editors::open(&engine, &document).await?;
                return Ok(editor);
            }
            if call.method == "blender.editor.open" || call.method == "blender.editor.export" {
                let input = blender::snapshot(&root, text(&p, "path")?)?;
                let source_hash = blender::hash(&input);
                if p["expectedVersion"].as_str() != Some(source_hash.as_str()) {
                    return Err(error(
                        "The game model changed. Inspect it before editing/exporting.",
                    ));
                }
                if call.method == "blender.editor.open" {
                    // Reopening keeps the original .blend even if the game now wears another version.
                    let editor = if let Some(existing) = self.0.editors.existing(&root_key, &p)? {
                        existing
                    } else {
                        let (bytes, _) = blender::editors::convert(
                            &engine,
                            scratch.path(),
                            &input,
                            false,
                            &check,
                        )
                        .await?;
                        self.editor_authorized(call, ctx, &root, &root_key, generation, &cancelled)
                            .await?;
                        if blender::hash(&blender::snapshot(&root, text(&p, "path")?)?)
                            != source_hash
                        {
                            return Err(error("The game model changed while creating its editor."));
                        }
                        self.0.editors.create_bound(
                            &root_key,
                            &p,
                            &bytes,
                            call.context.session_id.as_deref(),
                        )?
                    };
                    self.editor_authorized(call, ctx, &root, &root_key, generation, &cancelled)
                        .await?;
                    let document = self.0.editors.path(editor["id"].as_str().unwrap())?;
                    blender::editors::open(&engine, &document).await?;
                    return Ok(editor);
                }
                let (blend, editor) = self.0.editors.export_snapshot_bound(
                    &root_key,
                    &p,
                    call.context.session_id.as_deref(),
                )?;
                self.0.blender.admit()?;
                let id = self.0.blender.begin(
                    root_key.clone(),
                    &p,
                    source_hash,
                    json!({"operation":"editor-export"}),
                    version,
                )?;
                if p.get("saveId").is_some() {
                    self.0.blender.pin_save_review(&id, json!({"editor":editor,"exportChatId":call.context.session_id,"saveEventId":p["saveId"]}))?;
                    if let Err(error) = self.0.editors.begin_save_review(
                        &root_key,
                        call.context.session_id.as_deref(),
                        &p,
                        &id,
                    ) {
                        let _ = self.0.blender.fail(&id);
                        return Err(error);
                    }
                }
                let execution = async {
                    let (bytes, mut report) =
                        blender::editors::convert(&engine, scratch.path(), &blend, true, &check)
                            .await?;
                    check()?;
                    let current = self
                        .0
                        .authorizer
                        .resolve_context(&call.context, &requester_of(ctx), FsAccess::Write)
                        .await?;
                    if current.role != Role::Owner
                        || PathBuf::from(current.root).canonicalize().map_err(io)? != root
                    {
                        return Err(error("Workspace permission changed."));
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        let meta = std::fs::metadata(&root).map_err(io)?;
                        if (meta.dev(), meta.ino()) != physical {
                            return Err(error(
                                "The workspace directory changed during Blender export.",
                            ));
                        }
                    }
                    #[cfg(windows)]
                    {
                        let id =
                            cadre_daemon_support::win_fs::physical_identity(&root).map_err(io)?;
                        if (id.volume, id.file_id) != physical {
                            return Err(error(
                                "The workspace directory changed during Blender export.",
                            ));
                        }
                    }
                    if blender::hash(&blender::snapshot(&root, text(&p, "path")?)?)
                        != p["expectedVersion"].as_str().unwrap_or("")
                    {
                        return Err(error("The original game model changed during export."));
                    }
                    report["editor"] = editor;
                    report["exportChatId"] = json!(call.context.session_id);
                    if p.get("saveId").is_some() {
                        report["saveEventId"] = p["saveId"].clone();
                    }
                    check()?;
                    let result = self
                        .0
                        .blender
                        .finish(&id, scope, generation, bytes, None, report)?;
                    if p.get("saveId").is_some() {
                        self.0.editors.finish_save_review(
                            &root_key,
                            call.context.session_id.as_deref(),
                            &p,
                            &id,
                        )?;
                    }
                    Ok(result)
                }
                .await;
                if execution.is_err() {
                    let _ = self.0.blender.fail(&id);
                }
                return execution;
            }
            let options = blender::options(&p)?;
            let input = blender::snapshot(&root, text(&p, "path")?)?;
            let source_hash = blender::hash(&input);
            if p["expectedVersion"].as_str() != Some(source_hash.as_str()) {
                return Err(error(
                    "The selected model changed. Inspect it before running Blender.",
                ));
            }
            let id = self
                .0
                .blender
                .begin(root_key, &p, source_hash, options.clone(), version)?;
            let execution = async {
                let (bytes, thumbnail, report) =
                    blender::run(&engine, scratch.path(), &input, &options, &check).await?;
                self.admitted(generation, &cancelled)?;
                let current = self
                    .0
                    .authorizer
                    .resolve_context(&call.context, &requester_of(ctx), FsAccess::Write)
                    .await?;
                if current.role != Role::Owner
                    || PathBuf::from(current.root).canonicalize().map_err(io)? != root
                {
                    return Err(error("Workspace permission changed."));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    let now = std::fs::metadata(&root).map_err(io)?;
                    if now.dev() != root_identity.dev() || now.ino() != root_identity.ino() {
                        return Err(error(
                            "The workspace directory changed during Blender execution.",
                        ));
                    }
                }
                #[cfg(windows)]
                {
                    let now = cadre_daemon_support::win_fs::physical_identity(&root).map_err(io)?;
                    if (now.volume, now.file_id) != physical {
                        return Err(error(
                            "The workspace directory changed during Blender execution.",
                        ));
                    }
                }
                self.admitted(generation, &cancelled)?;
                self.0
                    .blender
                    .finish(&id, scope, generation, bytes, Some(thumbnail), report)
            }
            .await;
            if execution.is_err() {
                let _ = self.0.blender.fail(&id);
            }
            return execution;
        }
        let project_id = text(&p, "projectId")?;
        let project = projects::project(&root, project_id)?;
        let scene = text(&p, "scene")?.trim_start_matches("res://");
        let scene_path = projects::contained(&project, scene)?;
        if scene_path.extension().and_then(|v| v.to_str()) != Some("tscn") {
            return Err(error(
                "Binary .scn scenes are listed but cannot yet be extracted; save as .tscn in Godot",
            ));
        }
        let storage = directory(&root, ".cadre/scene-assets")?;
        let source_key = hash(format!("{project_id}/{scene}").as_bytes());
        let group_file = storage.join(format!("groups-{source_key}.json"));
        let mut groups = if group_file.exists() {
            read_json(&group_file)?
        } else {
            json!([])
        };
        if call.method == "scene.groups" {
            return Ok(json!({"groups":groups}));
        }
        if HELPER.is_empty() {
            return Err(error(
                "This build has no 3D Previewer scene helper: it was built without the bundled plugins",
            ));
        }
        let mut snapshot = Snapshot::default();
        snapshot.add(&project, scene)?;
        let fingerprint = snapshot.fingerprint();
        if p.get("fingerprint")
            .is_some_and(|v| v.as_str() != Some(&fingerprint))
        {
            return Err(error(
                "Scene or dependency changed. Refresh and reselect the asset before continuing.",
            ));
        }
        let nodes = p.get("nodes").cloned().unwrap_or_else(|| json!([]));
        let nodes_array = nodes
            .as_array()
            .filter(|a| {
                a.len() <= 256
                    && a.iter()
                        .all(|v| v.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 4096))
            })
            .ok_or_else(|| error("Select at most 256 scene nodes"))?;
        if call.method == "scene.group.save" {
            text(&p, "fingerprint")?;
            let full_key = hash(format!("{}:{fingerprint}:[]", hash(HELPER.as_bytes())).as_bytes());
            let full_index = read_json(&storage.join(format!("cache/{full_key}/manifest.json")))?;
            if !nodes_array.iter().all(|path| {
                full_index["nodes"]
                    .as_array()
                    .is_some_and(|all| all.iter().any(|node| node["path"] == *path))
            }) {
                return Err(error(
                    "Group contains a missing node; refresh and select it again",
                ));
            }
            let name = text(&p, "name")?;
            if name.chars().count() > 80 || nodes_array.is_empty() {
                return Err(error("A group needs a short name and selected nodes"));
            }
            let list = groups
                .as_array_mut()
                .ok_or_else(|| error("Invalid saved groups"))?;
            if list.len() >= 100 && !list.iter().any(|g| g["name"].as_str() == Some(name)) {
                return Err(error("This scene already has 100 groups"));
            }
            let group = group_record(
                &p,
                &nodes,
                &fingerprint,
                list.iter().find(|g| g["name"].as_str() == Some(name)),
            )?;
            list.retain(|g| g["name"].as_str() != Some(name));
            list.push(group);
            if serde_json::to_vec(&groups).map_err(io)?.len() > 24 * 1024 {
                return Err(error(
                    "Saved groups exceed 24 KiB; select fewer nodes or use a parent node",
                ));
            }
            let temporary = storage.join(format!("{}.tmp", uuid::Uuid::new_v4()));
            write(&temporary, serde_json::to_vec(&groups).map_err(io)?)?;
            std::fs::rename(temporary, group_file).map_err(io)?;
            return Ok(json!({"groups":groups}));
        }
        let key = hash(format!("{}:{fingerprint}:{nodes}", hash(HELPER.as_bytes())).as_bytes());
        let relative = format!(".cadre/scene-assets/cache/{key}");
        let cache = directory(&root, &relative)?;
        if !cache.join("manifest.json").exists() || !cache.join("preview.glb").exists() {
            let jobs = directory(&root, ".cadre/scene-assets/jobs")?;
            let job = jobs.join(uuid::Uuid::new_v4().to_string());
            std::fs::create_dir(&job).map_err(io)?;
            let _cleanup = Cleanup(job.clone());
            snapshot.save(&job)?;
            write(
                &job.join("project.godot"),
                "config_version=5\n[rendering]\nrenderer/rendering_method=\"gl_compatibility\"\n",
            )?;
            write(&job.join("scene-assets.gd"), HELPER)?;
            write(
                &job.join("request.json"),
                serde_json::to_vec(&json!({"scene":scene,"nodes":nodes,"output":job}))
                    .map_err(io)?,
            )?;
            let config = crate::paths::read_plugin_config(&self.0.state, "cadre.godot-play");
            let (engine, _) =
                projects::engine(config.get("godotPath").and_then(Value::as_str)).await?;
            // Only the private project is imported; original scripts, autoloads and editor plugins never enter it.
            self.run(
                &engine,
                &job,
                &["--editor", "--import"],
                generation,
                &cancelled,
            )
            .await?;
            self.run(
                &engine,
                &job,
                &["--script", "res://scene-assets.gd", "--", "request.json"],
                generation,
                &cancelled,
            )
            .await?;
            self.admitted(generation, &cancelled)?;
            let current = self
                .0
                .authorizer
                .resolve_context(&call.context, &requester_of(ctx), FsAccess::Write)
                .await?;
            if current.role != Role::Owner
                || PathBuf::from(current.root).canonicalize().map_err(io)? != root
            {
                return Err(error("Workspace permission changed during extraction"));
            }
            let glb = std::fs::read(job.join("preview.glb")).map_err(io)?;
            if glb.len() > 32 * 1024 * 1024 {
                return Err(error(
                    "Scene preview exceeds 32 MiB; select a smaller asset",
                ));
            }
            let manifest = std::fs::read(job.join("manifest.json")).map_err(io)?;
            write(&cache.join("preview.glb"), glb)?;
            write(&cache.join("manifest.json"), manifest)?;
        }
        let manifest = read_json(&cache.join("manifest.json"))?;
        let all = manifest["nodes"]
            .as_array()
            .ok_or_else(|| error("Invalid scene index"))?;
        let offset = p.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let mut page = Vec::new();
        let mut bytes = 0;
        for node in all.iter().skip(offset).take(60) {
            let size = serde_json::to_vec(node).map_err(io)?.len();
            if bytes + size > 24 * 1024 {
                break;
            }
            bytes += size;
            page.push(node.clone());
        }
        if page.is_empty() && offset < all.len() {
            return Err(error("A scene node exceeds the preview metadata limit"));
        }
        let next = offset.saturating_add(page.len());
        let answer = json!({"file":format!("{relative}/preview.glb"),"fingerprint":fingerprint,"nodes":page,"total":all.len(),"next":if next<all.len(){Some(next)}else{None},"warnings":manifest["warnings"].as_array().map(|w|w.iter().take(20).collect::<Vec<_>>()),"groups":groups,"scripts":snapshot.scripts.iter().take(20).collect::<Vec<_>>()});
        // Leave room for the bridge envelope under its 64 KiB JSON ceiling.
        if serde_json::to_vec(&answer).map_err(io)?.len() > 60 * 1024 {
            return Err(error(
                "Scene metadata exceeds the preview limit; use a smaller source scene",
            ));
        }
        Ok(answer)
    }
    async fn run(
        &self,
        engine: &Path,
        job: &Path,
        args: &[&str],
        generation: u64,
        cancelled: &AtomicBool,
    ) -> StudioResult<()> {
        let log_path = job.join("worker.log");
        let log = std::fs::File::create(&log_path).map_err(io)?;
        let mut child = cadre_process::tokio_command(engine)
            .args(["--headless", "--path"])
            .arg(job)
            .args(args)
            .current_dir(job)
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().map_err(io)?)
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .map_err(io)?;
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            if let Err(e) = self.admitted(generation, cancelled) {
                let _ = child.kill().await;
                return Err(e);
            }
            if std::time::Instant::now() > deadline
                || std::fs::metadata(&log_path).is_ok_and(|m| m.len() > 2 * 1024 * 1024)
            {
                let _ = child.kill().await;
                return Err(error(
                    "Godot scene extraction exceeded its time or output limit",
                ));
            }
            if let Some(status) = child.try_wait().map_err(io)? {
                if status.success() {
                    return Ok(());
                }
                let output = std::fs::read_to_string(&log_path).unwrap_or_default();
                return Err(error(format!(
                    "Godot could not extract this scene: {}",
                    output
                        .chars()
                        .rev()
                        .take(2000)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect::<String>()
                )));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

impl crate::plugins::ServicePlugin for Router {
    fn handle_owned_cancellation(&self, call: &PluginCall, ctx: &dyn ReplyContext) -> bool {
        if call.plugin_id != PLUGIN_ID || call.method != "blender.program.cancelInstall" {
            return false;
        }
        let result = (|| {
            if is_relay_connection(ctx.connection_id())
                || call.contribution_id != "cadre.3d-previewer.editor"
            {
                return Err(error(
                    "Only the originating local Blender tab may cancel its installation.",
                ));
            }
            let p = call
                .params
                .as_ref()
                .ok_or_else(|| error("Missing installation cancellation identity."))?;
            let operation = text(p, "operationId")?;
            let context = serde_json::to_string(&call.context).map_err(io)?;
            let _gate = self.0.install_commit.lock().unwrap();
            let pending = self.0.install_pending.lock().unwrap();
            let owned = pending
                .get(operation)
                .is_some_and(|(connection, tab, original, flag)| {
                    if connection == ctx.connection_id()
                        && Some(tab.as_str()) == call.instance_id.as_deref()
                        && original == &context
                    {
                        flag.store(true, Ordering::SeqCst);
                        true
                    } else {
                        false
                    }
                });
            Ok(json!({"cancelled":owned}))
        })();
        crate::asset_studio::router::reply(ctx, call, result);
        true
    }
    fn generation(&self) -> u64 {
        self.0.generation.load(Ordering::SeqCst)
    }
    fn set_enabled(&self, enabled: bool) {
        let _commit = self.0.install_commit.lock().unwrap();
        self.0.editors.set_enabled(enabled);
        if self.0.enabled.swap(enabled, Ordering::SeqCst) != enabled {
            self.0.generation.fetch_add(1, Ordering::SeqCst);
            self.0.blender.clear();
        }
    }
    fn on_disconnect(&self, id: &str) {
        let _commit = self.0.install_commit.lock().unwrap();
        // Admission registers the exact operation before the ordinary pending-call map.
        // Cover both maps under the same commit gate so disconnect cannot miss that boundary.
        for (connection, _, _, flag) in self.0.install_pending.lock().unwrap().values() {
            if connection == id {
                flag.store(true, Ordering::SeqCst);
            }
        }
        for (connection, _, flag) in self.0.pending.lock().unwrap().values() {
            if connection == id {
                flag.store(true, Ordering::SeqCst);
            }
        }
    }
    fn handle_authorized(
        &self,
        call: PluginCall,
        ctx: Arc<dyn ReplyContext>,
        generation: u64,
    ) -> futures::future::BoxFuture<'static, ()> {
        if self.handle_owned_cancellation(&call, ctx.as_ref()) {
            return Box::pin(async {});
        }
        let router = self.clone();
        let id = uuid::Uuid::new_v4().to_string();
        let flag = Arc::new(AtomicBool::new(false));
        let installer = call.method == "blender.program.install";
        let operation = call
            .params
            .as_ref()
            .and_then(|p| p["operationId"].as_str())
            .filter(|v| uuid::Uuid::parse_str(v).is_ok_and(|id| id.to_string() == *v))
            .map(str::to_string);
        if installer {
            let _gate = self.0.install_commit.lock().unwrap();
            if let Some(operation) = operation.as_ref() {
                let mut pending = self.0.install_pending.lock().unwrap();
                if pending.contains_key(operation) {
                    flag.store(true, Ordering::SeqCst);
                } else {
                    pending.insert(
                        operation.clone(),
                        (
                            ctx.connection_id().into(),
                            call.instance_id.clone().unwrap_or_default(),
                            serde_json::to_string(&call.context).unwrap_or_default(),
                            flag.clone(),
                        ),
                    );
                }
            } else {
                flag.store(true, Ordering::SeqCst);
            }
        }
        self.0.pending.lock().unwrap().insert(
            id.clone(),
            (
                ctx.connection_id().into(),
                call.instance_id.clone().unwrap_or_default(),
                flag.clone(),
            ),
        );
        let worker_flag = flag.clone();
        let work = async move {
            let result = router
                .answer(&call, ctx.as_ref(), generation, worker_flag.clone())
                .await;
            router.0.pending.lock().unwrap().remove(&id);
            if installer {
                if let Some(operation) = operation {
                    let mut pending = router.0.install_pending.lock().unwrap();
                    if pending
                        .get(&operation)
                        .is_some_and(|(_, _, _, token)| Arc::ptr_eq(token, &worker_flag))
                    {
                        pending.remove(&operation);
                    }
                }
            }
            crate::asset_studio::router::reply(ctx.as_ref(), &call, result);
        };
        if installer {
            // A dropped reply waiter revokes work but never aborts owned mount cleanup.
            let waiter = tokio::spawn(work);
            let guard = InstallWaiter {
                router: self.clone(),
                flag,
            };
            Box::pin(async move {
                let _guard = guard;
                let _ = waiter.await;
            })
        } else {
            Box::pin(work)
        }
    }
    fn refuse(&self, ctx: &dyn ReplyContext, call: &PluginCall, message: &str) {
        crate::asset_studio::router::reply_unroutable(ctx, call, message);
    }
}

struct InstallWaiter {
    router: Router,
    flag: Arc<AtomicBool>,
}
impl Drop for InstallWaiter {
    fn drop(&mut self) {
        let _gate = self.router.0.install_commit.lock().unwrap();
        self.flag.store(true, Ordering::SeqCst);
    }
}

/// No scripts or project settings cross into the importer. Godot handles the actual resource format.
#[derive(Default)]
struct Snapshot {
    files: BTreeMap<String, Vec<u8>>,
    scripts: Vec<String>,
    total: usize,
}
fn field(line: &str, key: &str) -> Option<String> {
    let tail = line.split_once(&format!("{key}="))?.1;
    let mut stream = serde_json::Deserializer::from_str(tail).into_iter::<String>();
    stream.next()?.ok()
}
impl Snapshot {
    fn add(&mut self, root: &Path, relative: &str) -> StudioResult<()> {
        let relative = relative.strip_prefix("res://").unwrap_or(relative);
        if self.files.contains_key(relative) {
            return Ok(());
        }
        if self.files.len() > 2000 {
            return Err(error("Scene has too many dependencies"));
        }
        let path = projects::contained(root, relative)?;
        let size = std::fs::metadata(&path).map_err(io)?.len();
        if size > 32 * 1024 * 1024 || self.total.saturating_add(size as usize) > MAX_BYTES {
            return Err(error("Scene dependencies exceed the extraction budget"));
        }
        let bytes = std::fs::read(&path).map_err(io)?;
        self.total += bytes.len();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        self.files.insert(relative.into(), vec![]); // Break resource cycles.
        let result = match ext {
            "tscn" | "tres" => {
                let source = String::from_utf8(bytes).map_err(io)?;
                let mut scripts = Vec::new();
                let mut lines = Vec::new();
                for line in source.lines() {
                    if line.trim_start().starts_with("[ext_resource ") {
                        let dependency = field(line, "path")
                            .ok_or_else(|| error("Resource has no readable path"))?;
                        if matches!(
                            Path::new(&dependency).extension().and_then(|e| e.to_str()),
                            Some("gd" | "cs" | "gdextension")
                        ) || field(line, "type").is_some_and(|t| t.contains("Script"))
                        {
                            if let Some(id) = field(line, "id") {
                                scripts.push(id);
                            }
                            self.scripts.push(dependency);
                            continue;
                        }
                        self.add(root, &dependency)?;
                    }
                    if line.trim_start().starts_with("script =") || line.contains("script/source") {
                        continue;
                    }
                    if line.contains("type=\"GDScript\"") || line.contains("type=\"CSharpScript\"")
                    {
                        return Err(error(
                            "Embedded scripts must be externalized before scene extraction",
                        ));
                    }
                    lines.push(line.to_owned());
                }
                let mut sanitized = lines.join("\n");
                for id in scripts {
                    sanitized = sanitized
                        .replace(&format!("ExtResource(\"{id}\")"), "null")
                        .replace(&format!("ExtResource( \"{id}\" )"), "null");
                }
                sanitized.into_bytes()
            }
            "glb" | "gltf" => {
                let document: Value = if ext == "gltf" {
                    serde_json::from_slice(&bytes).map_err(io)?
                } else {
                    if bytes.len() < 20 {
                        return Err(error("Invalid GLB"));
                    }
                    let length = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
                    serde_json::from_slice(
                        bytes
                            .get(20..20 + length)
                            .ok_or_else(|| error("Invalid GLB JSON"))?,
                    )
                    .map_err(io)?
                };
                for list in ["buffers", "images"] {
                    for entry in document[list].as_array().into_iter().flatten() {
                        if let Some(uri) = entry["uri"].as_str().filter(|u| !u.starts_with("data:"))
                        {
                            let parent = Path::new(relative).parent().unwrap_or(Path::new(""));
                            if uri.contains(':') || uri.starts_with('/') || uri.contains('%') {
                                return Err(error(
                                    "Model uses an unsupported external resource URI",
                                ));
                            }
                            self.add(root, &parent.join(uri).to_string_lossy())?;
                        }
                    }
                }
                bytes
            }
            "png" | "jpg" | "jpeg" | "webp" | "svg" | "bin" => bytes,
            "gdshader" => {
                if bytes.windows(8).any(|w| w == b"#include") {
                    return Err(error(
                        "Shader includes are not supported by scene extraction",
                    ));
                }
                bytes
            }
            _ => return Err(error(format!("Unsupported scene dependency: {relative}"))),
        };
        self.files.insert(relative.into(), result);
        Ok(())
    }
    fn fingerprint(&self) -> String {
        let mut digest = Sha256::new();
        for (name, bytes) in &self.files {
            digest.update(name.as_bytes());
            digest.update([0]);
            digest.update(bytes);
        }
        crate::node_runtime::lower_hex(&digest.finalize())
    }
    fn save(&self, root: &Path) -> StudioResult<()> {
        for (name, bytes) in &self.files {
            let path = root.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            write(&path, bytes)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn blender_refusal_error(
        role: Role,
        connection: &str,
        generation: u64,
        cancelled: bool,
        method: &str,
    ) -> StudioError {
        use cadre_fs::{FsAuthorizer, FsRootGrant, FsRootKind};
        struct Sessions;
        impl crate::asset_studio::SessionWorkspaces for Sessions {
            fn cwd_of(&self, _: &str) -> Option<String> {
                None
            }
        }
        struct Wire(String);
        impl ReplyContext for Wire {
            fn connection_id(&self) -> &str {
                &self.0
            }
            fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
        }
        let root = tempfile::tempdir().unwrap();
        let path =
            cadre_fs::paths::strip_verbatim(&root.path().canonicalize().unwrap().to_string_lossy());
        let authorizer = FsAuthorizer::new(
            Arc::new(move || vec![FsRootGrant::new("game", FsRootKind::Project, &path)]),
            Arc::new(move |_| Some(role)),
        );
        let router = Router::new(
            StudioAuthorizer::new(Arc::new(Sessions), Arc::new(authorizer)),
            root.path().join("state"),
        );
        crate::plugins::ServicePlugin::set_enabled(&router, true);
        let ws =
            cadre_fs::paths::strip_verbatim(&root.path().canonicalize().unwrap().to_string_lossy());
        let call: PluginCall = serde_json::from_value(json!({"type":"plugin.call","pluginId":PLUGIN_ID,"contributionId":"cadre.3d-previewer.editor","instanceId":"tab","context":{"machineId":"m","workspacePath":ws},"method":method,"params":{"executable":if cfg!(windows) { r"C:\does\not\exist\blender.exe" } else { "/does/not/exist/Blender" }}})).unwrap();
        router
            .answer(
                &call,
                &Wire(connection.into()),
                generation,
                Arc::new(AtomicBool::new(cancelled)),
            )
            .await
            .unwrap_err()
    }
    #[cfg(target_os = "macos")]
    async fn blender_refusal(
        role: Role,
        connection: &str,
        generation: u64,
        cancelled: bool,
        method: &str,
    ) -> String {
        blender_refusal_error(role, connection, generation, cancelled, method)
            .await
            .message
    }
    #[tokio::test]
    async fn blender_unsupported_connection_returns_non_recoverable_local_mac_code() {
        let relay = blender_refusal_error(
            Role::Owner,
            "relay:remote",
            1,
            false,
            "blender.editor.saves",
        )
        .await;
        assert_eq!(relay.code, "LOCAL_MAC_REQUIRED");
        assert!(!relay.recoverable);
        assert!(relay.message.contains("local desktop"));

        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let local =
                blender_refusal_error(Role::Owner, "local-one", 1, false, "blender.editor.saves")
                    .await;
            assert_eq!(local.code, "LOCAL_MAC_REQUIRED");
            assert!(!local.recoverable);
            assert!(local.message.contains("local desktop"));
        }

        #[cfg(any(target_os = "macos", windows))]
        {
            let collaborator = blender_refusal_error(
                Role::Collaborator,
                "local-one",
                1,
                false,
                "blender.editor.saves",
            )
            .await;
            assert_eq!(collaborator.code, "OWNER_REQUIRED");
            assert!(!collaborator.recoverable);
            assert!(collaborator.message.contains("local workspace owner"));
        }
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn blender_requires_local_owner_and_current_lifecycle_before_any_program_probe() {
        assert!(
            blender_refusal(Role::Collaborator, "local-one", 1, false, "blender.probe")
                .await
                .contains("local workspace owner")
        );
        assert!(
            blender_refusal(Role::Observer, "local-one", 1, false, "blender.probe")
                .await
                .contains("read-only")
        );
        assert!(
            blender_refusal(Role::Owner, "relay:remote", 1, false, "blender.probe")
                .await
                .contains("local desktop")
        );
        assert!(
            blender_refusal(Role::Owner, "local-one", 0, false, "blender.probe")
                .await
                .contains("cancelled")
        );
        assert!(
            blender_refusal(Role::Owner, "local-one", 1, true, "blender.probe")
                .await
                .contains("cancelled")
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn blender_program_changes_require_local_owner_and_current_lifecycle() {
        for method in [
            "blender.program.discover",
            "blender.program.select",
            "blender.program.reset",
        ] {
            assert!(
                blender_refusal(Role::Collaborator, "local-one", 1, false, method)
                    .await
                    .contains("local workspace owner")
            );
            assert!(
                blender_refusal(Role::Owner, "relay:remote", 1, false, method)
                    .await
                    .contains("local desktop")
            );
            assert!(blender_refusal(Role::Owner, "local-one", 0, false, method)
                .await
                .contains("cancelled"));
            assert!(blender_refusal(Role::Owner, "local-one", 1, true, method)
                .await
                .contains("cancelled"));
        }
    }

    #[cfg(target_os = "macos")]
    struct ProgramWire;
    #[cfg(target_os = "macos")]
    impl ReplyContext for ProgramWire {
        fn connection_id(&self) -> &str {
            "local-program"
        }
        fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
    }
    #[cfg(target_os = "macos")]
    fn program_fixture() -> (tempfile::TempDir, Router, Arc<AtomicBool>) {
        use cadre_fs::{FsAuthorizer, FsRootGrant, FsRootKind};
        struct Sessions;
        impl crate::asset_studio::SessionWorkspaces for Sessions {
            fn cwd_of(&self, _: &str) -> Option<String> {
                None
            }
        }
        let root = tempfile::tempdir().unwrap();
        let path = root
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let owner = Arc::new(AtomicBool::new(true));
        let grant = Arc::clone(&owner);
        let authorizer = FsAuthorizer::new(
            Arc::new(move || vec![FsRootGrant::new("game", FsRootKind::Project, &path)]),
            Arc::new(move |_| {
                Some(if grant.load(Ordering::SeqCst) {
                    Role::Owner
                } else {
                    Role::Collaborator
                })
            }),
        );
        let router = Router::new(
            StudioAuthorizer::new(Arc::new(Sessions), Arc::new(authorizer)),
            root.path().join("state"),
        );
        crate::plugins::ServicePlugin::set_enabled(&router, true);
        (root, router, owner)
    }
    #[cfg(target_os = "macos")]
    fn program_call(root: &Path, method: &str, params: Value) -> PluginCall {
        serde_json::from_value(json!({"type":"plugin.call","pluginId":PLUGIN_ID,"contributionId":"cadre.3d-previewer.editor","instanceId":"program-tab","context":{"machineId":"m","workspacePath":root.canonicalize().unwrap()},"method":method,"params":params})).unwrap()
    }
    #[cfg(target_os = "macos")]
    async fn ask_program(
        router: &Router,
        root: &Path,
        method: &str,
        params: Value,
    ) -> StudioResult<Value> {
        router
            .answer(
                &program_call(root, method, params),
                &ProgramWire,
                1,
                Arc::new(AtomicBool::new(false)),
            )
            .await
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn installer_disconnect_covers_operation_registered_before_ordinary_pending_call() {
        use crate::plugins::ServicePlugin;
        let (root, router, _) = program_fixture();
        let flag = Arc::new(AtomicBool::new(false));
        let operation = uuid::Uuid::new_v4().to_string();
        // Reproduce the admission boundary before the ordinary pending map is populated.
        router.0.install_pending.lock().unwrap().insert(
            operation,
            (
                "local-program".into(),
                "program-tab".into(),
                "scope".into(),
                flag.clone(),
            ),
        );
        assert!(router.0.pending.lock().unwrap().is_empty());
        router.on_disconnect("other-connection");
        assert!(!flag.load(Ordering::SeqCst));
        router.on_disconnect("local-program");
        assert!(flag.load(Ordering::SeqCst));
        assert!(!root.path().join("state/blender-toolchains").exists());
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn exact_owned_install_cancellation_survives_scope_loss_and_plugin_disable() {
        use crate::plugins::ServicePlugin;
        let (root, router, owner) = program_fixture();
        let operation = uuid::Uuid::new_v4().to_string();
        let mut call = program_call(
            root.path(),
            "blender.program.cancelInstall",
            json!({"operationId":operation}),
        );
        let flag = Arc::new(AtomicBool::new(false));
        router.0.install_pending.lock().unwrap().insert(
            operation,
            (
                "local-program".into(),
                "program-tab".into(),
                serde_json::to_string(&call.context).unwrap(),
                flag.clone(),
            ),
        );
        owner.store(false, Ordering::SeqCst);
        router.set_enabled(false);
        call.instance_id = Some("wrong-tab".into());
        assert!(router.handle_owned_cancellation(&call, &ProgramWire));
        assert!(!flag.load(Ordering::SeqCst));
        call.instance_id = Some("program-tab".into());
        let original_context = call.context.clone();
        call.context.workspace_path = Some("/different".into());
        assert!(router.handle_owned_cancellation(&call, &ProgramWire));
        assert!(!flag.load(Ordering::SeqCst));
        call.context = original_context;
        assert!(router.handle_owned_cancellation(&call, &ProgramWire));
        assert!(flag.load(Ordering::SeqCst));
        assert!(!root.path().join("state/blender-toolchains").exists());
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn cancelling_an_admitted_waiting_install_never_downloads_or_allocates_private_storage() {
        use crate::plugins::ServicePlugin;
        let (root, router, _) = program_fixture();
        let permit = router.0.serial.acquire().await.unwrap();
        let operation = uuid::Uuid::new_v4().to_string();
        let call = program_call(
            root.path(),
            "blender.program.install",
            json!({"operationId":operation,"expectedInstall":null,"release":crate::blender_tools::installer::release()}),
        );
        let waiter = router.handle_authorized(call, Arc::new(ProgramWire), 1);
        assert!(router
            .0
            .install_pending
            .lock()
            .unwrap()
            .contains_key(&operation));
        let cancellation = program_call(
            root.path(),
            "blender.program.cancelInstall",
            json!({"operationId":operation}),
        );
        assert!(router.handle_owned_cancellation(&cancellation, &ProgramWire));
        drop(permit);
        tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .unwrap();
        assert!(router.0.install_pending.lock().unwrap().is_empty());
        assert!(!root.path().join("state/blender-toolchains").exists());
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn routed_install_cancellation_closes_a_quiet_download_after_authority_is_lost() {
        use crate::plugins::ServicePlugin;
        use tokio::io::AsyncReadExt;
        let (root, router, owner) = program_fixture();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        router.0.installer.set_test_download_url(format!(
            "http://{}/official.dmg",
            listener.local_addr().unwrap()
        ));
        let (ready, accepted) = tokio::sync::oneshot::channel();
        let peer = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 4096];
            assert!(stream.read(&mut request).await.unwrap() > 0);
            ready.send(()).unwrap();
            assert_eq!(
                stream.read(&mut request).await.unwrap(),
                0,
                "cancel must close the quiet download socket"
            );
        });
        let operation = uuid::Uuid::new_v4().to_string();
        let call = program_call(
            root.path(),
            "blender.program.install",
            json!({"operationId":operation,"expectedInstall":null,"release":crate::blender_tools::installer::release()}),
        );
        let waiter = router.handle_authorized(call, Arc::new(ProgramWire), 1);
        tokio::time::timeout(Duration::from_secs(3), accepted)
            .await
            .unwrap()
            .unwrap();
        owner.store(false, Ordering::SeqCst);
        let cancellation = program_call(
            root.path(),
            "blender.program.cancelInstall",
            json!({"operationId":operation}),
        );
        assert!(router.handle_owned_cancellation(&cancellation, &ProgramWire));
        owner.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(3), waiter)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), peer)
            .await
            .unwrap()
            .unwrap();
        let scope = serde_json::to_string(&("local-program", "program-tab", &cancellation.context))
            .unwrap();
        let info = router.0.installer.info(&scope, Some(&operation)).unwrap();
        assert!(info["installed"].is_null());
        assert_eq!(info["progress"]["phase"], "stopped");
        assert!(
            info["revision"].is_string(),
            "the used confirmation stays consumed"
        );
        assert!(!info["interrupted"].as_bool().unwrap());
    }
    #[cfg(target_os = "macos")]
    fn fake_program(root: &Path, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = root.join("Blender");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }
    #[cfg(target_os = "macos")]
    #[derive(Default)]
    pub(super) struct ProgramProbePause {
        entered: tokio::sync::Notify,
        proceed: tokio::sync::Notify,
    }
    #[cfg(target_os = "macos")]
    pub(super) async fn pause_after_program_probe(slot: &Mutex<Option<Arc<ProgramProbePause>>>) {
        let pause = slot.lock().unwrap().take();
        if let Some(pause) = pause {
            pause.entered.notify_one();
            pause.proceed.notified().await;
        }
    }
    #[cfg(target_os = "macos")]
    const PROGRAM_FIXTURE_PROBE_SECONDS: u64 = 30;
    #[cfg(target_os = "macos")]
    const PROGRAM_TEST_TIMEOUT: Duration = Duration::from_secs(15);
    #[cfg(target_os = "macos")]
    fn slow_probe_fixture() -> (tempfile::TempDir, Router, Arc<AtomicBool>) {
        let (root, mut router, owner) = program_fixture();
        // Exercise the real fixture process even when a shared runner is busy.
        Arc::get_mut(&mut router.0).unwrap().program_probe_seconds = PROGRAM_FIXTURE_PROBE_SECONDS;
        (root, router, owner)
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn blender_program_probe_failure_keeps_previous_choice_and_discovery_never_executes() {
        let (root, router, _) = slow_probe_fixture();
        let engine = fake_program(root.path(), "echo 'Blender 4.5.3'");
        let selected = ask_program(
            &router,
            root.path(),
            "blender.program.select",
            json!({"executable":engine,"expectedChoice":null}),
        )
        .await
        .unwrap();
        fake_program(
            root.path(),
            r#"echo ran > "$0.executed"; echo 'invalid version'"#,
        );
        let discovered = ask_program(&router, root.path(), "blender.program.discover", json!({}))
            .await
            .unwrap();
        assert_eq!(selected["revision"], discovered["revision"]);
        assert!(!engine.with_extension("executed").exists());
        let error = ask_program(
            &router,
            root.path(),
            "blender.program.select",
            json!({"executable":engine,"expectedChoice":selected["revision"]}),
        )
        .await
        .expect_err("the invalid version must be refused");
        assert!(error.message.contains("did not identify itself as Blender"));
        assert!(engine.with_extension("executed").exists());
        assert_eq!(
            ask_program(&router, root.path(), "blender.program.discover", json!({}))
                .await
                .unwrap()["revision"],
            selected["revision"]
        );
        ask_program(
            &router,
            root.path(),
            "blender.program.reset",
            json!({"expectedChoice":selected["revision"]}),
        )
        .await
        .unwrap();
        assert!(engine.is_file());
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn blender_program_cancellation_or_owner_revocation_after_probe_cannot_publish_choice() {
        for revoke in [false, true] {
            let (root, router, owner) = slow_probe_fixture();
            let engine = fake_program(root.path(), "echo 'Blender 4.5.3'");
            let cancel = Arc::new(AtomicBool::new(false));
            let pause = Arc::new(ProgramProbePause::default());
            *router.0.after_program_probe.lock().unwrap() = Some(pause.clone());
            let call = program_call(
                root.path(),
                "blender.program.select",
                json!({"executable":engine,"expectedChoice":null}),
            );
            let selection = router.answer(&call, &ProgramWire, 1, cancel.clone());
            tokio::pin!(selection);
            tokio::select! {
                result = &mut selection => panic!("selection finished before the probe barrier: {result:?}"),
                entered = tokio::time::timeout(Duration::from_secs(PROGRAM_FIXTURE_PROBE_SECONDS) + PROGRAM_TEST_TIMEOUT, pause.entered.notified()) => {
                    entered.expect("selection did not reach the probe barrier");
                }
            }
            if revoke {
                owner.store(false, Ordering::SeqCst);
            } else {
                cancel.store(true, Ordering::SeqCst);
            }
            pause.proceed.notify_one();
            let error = tokio::time::timeout(PROGRAM_TEST_TIMEOUT, selection)
                .await
                .expect("selection did not finish after the probe barrier")
                .expect_err("selection must recheck permission after probing");
            let expected = if revoke {
                "permission changed"
            } else {
                "cancelled"
            };
            assert!(error.message.contains(expected), "{error:?}");
            assert!(router.0.programs.discover().unwrap()["selected"].is_null());
        }
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "requires explicit CADRE_TEST_BLENDER_PROGRAM official Blender path"]
    async fn real_blender_program_choice_round_trip() {
        let engine = PathBuf::from(
            std::env::var_os("CADRE_TEST_BLENDER_PROGRAM").expect("set official Blender path"),
        );
        let (root, router, _) = program_fixture();
        let saved = ask_program(
            &router,
            root.path(),
            "blender.program.select",
            json!({"executable":engine,"expectedChoice":null}),
        )
        .await
        .unwrap();
        assert!(saved["selected"]["version"]
            .as_str()
            .unwrap()
            .starts_with("Blender "));
        let restarted = crate::blender_tools::programs::Programs::new(root.path().join("state"));
        assert_eq!(restarted.discover().unwrap()["revision"], saved["revision"]);
        ask_program(
            &router,
            root.path(),
            "blender.program.reset",
            json!({"expectedChoice":saved["revision"]}),
        )
        .await
        .unwrap();
        assert!(engine.is_file());
    }

    /// Explicit external-runtime check; never pretend a fake process proves Blender integration.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "requires CADRE_TEST_BLENDER and CADRE_TEST_BLENDER_GLB; see Blender review"]
    async fn real_blender_executes_a_fixed_job_through_the_scene_router() {
        use base64::Engine;
        use cadre_fs::{FsAuthorizer, FsRootGrant, FsRootKind};
        struct Sessions;
        impl crate::asset_studio::SessionWorkspaces for Sessions {
            fn cwd_of(&self, _: &str) -> Option<String> {
                None
            }
        }
        struct Wire;
        impl ReplyContext for Wire {
            fn connection_id(&self) -> &str {
                "local-real-blender"
            }
            fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
        }
        let executable = std::env::var("CADRE_TEST_BLENDER").expect("set CADRE_TEST_BLENDER");
        let fixture = std::env::var("CADRE_TEST_BLENDER_GLB").expect("set CADRE_TEST_BLENDER_GLB");
        let original = std::fs::read(fixture).unwrap();
        let expected = hash(&original);
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("assets")).unwrap();
        std::fs::write(root.join("assets/source.glb"), &original).unwrap();
        let grant = root.to_string_lossy().into_owned();
        let authorizer = Arc::new(FsAuthorizer::new(
            Arc::new(move || vec![FsRootGrant::new("game", FsRootKind::Project, &grant)]),
            Arc::new(|_| Some(Role::Owner)),
        ));
        let router = Router::new(
            StudioAuthorizer::new(Arc::new(Sessions), authorizer.clone()),
            root.join("state"),
        );
        crate::plugins::ServicePlugin::set_enabled(&router, true);
        let mut call: PluginCall = serde_json::from_value(json!({"type":"plugin.call","pluginId":PLUGIN_ID,"contributionId":"cadre.3d-previewer.editor","instanceId":"tab","context":{"machineId":"m","workspacePath":root},"method":"blender.run","params":{"executable":executable,"operation":"fit","height":1.5,"turn":90,"path":"assets/source.glb","expectedGameId":"real-blender-game","expectedVersion":expected}})).unwrap();
        let result = router
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap();
        assert!(result["version"].as_str().unwrap().starts_with("Blender "));
        assert!((result["report"]["after"]["height"].as_f64().unwrap() - 1.5).abs() < 0.001);
        assert!(result["report"]["after"]["min"][2].as_f64().unwrap().abs() < 0.001);
        assert_eq!(result["sourceVersion"], expected);
        assert_eq!(
            hash(&std::fs::read(root.join("assets/source.glb")).unwrap()),
            expected
        );
        call.method = "blender.page".into();
        let mut bytes = Vec::new();
        loop {
            call.params = Some(json!({"id":result["id"],"offset":bytes.len()}));
            let page = router
                .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
                .await
                .unwrap();
            bytes.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(page["base64"].as_str().unwrap())
                    .unwrap(),
            );
            if page["next"].is_null() {
                break;
            }
        }
        assert_eq!(bytes.len() as u64, result["size"].as_u64().unwrap());
        assert_eq!(hash(&bytes), result["sha256"]);
        crate::blender_tools::validate(&bytes).unwrap();
        call.instance_id = Some("another-tab".into());
        assert!(router
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap_err()
            .message
            .contains("current workspace/tab"));
        crate::plugins::ServicePlugin::set_enabled(&router, false);
        assert!(router
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap_err()
            .message
            .contains("cancelled"));
        // Recreate the native router, not Blender: no old connection/tab lease is restored.
        let restarted = Router::new(
            StudioAuthorizer::new(Arc::new(Sessions), authorizer),
            root.join("state"),
        );
        crate::plugins::ServicePlugin::set_enabled(&restarted, true);
        call.method = "blender.history".into();
        call.params = Some(json!({}));
        let history = restarted
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap();
        assert_eq!(history["receipts"][0]["id"], result["id"]);
        assert_eq!(history["receipts"][0]["sha256"], hash(&bytes));
        call.method = "blender.page".into();
        call.params = Some(json!({"id":result["id"],"offset":0}));
        assert!(restarted
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .is_err());
        call.method = "blender.restore".into();
        call.params = Some(json!({"id":result["id"],"expectedGameId":"real-blender-game"}));
        let restored = restarted
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap();
        assert_eq!(restored["report"], result["report"]);
        call.method = "blender.page".into();
        call.params = Some(json!({"id":result["id"],"offset":0}));
        let recovered = restarted
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap();
        assert_eq!(recovered["sha256"], hash(&bytes));
        println!(
            "REAL_FIXED_BLENDER_DURABILITY {}",
            json!({"version":result["version"],"sourceSha256":expected,"outputSha256":hash(&bytes),"outputBytes":bytes.len(),"report":restored["report"],"restartHistoryRetained":true,"oldLeaseDenied":true,"explicitRestoreVerified":true})
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "requires CADRE_TEST_BLENDER and CADRE_TEST_BLENDER_GLB; see Blender review"]
    async fn real_blender_retained_save_exports_through_router_after_restart() {
        use cadre_fs::{FsAuthorizer, FsRootGrant, FsRootKind};
        struct Sessions(String);
        impl crate::asset_studio::SessionWorkspaces for Sessions {
            fn cwd_of(&self, session: &str) -> Option<String> {
                (session == "blender-chat").then(|| self.0.clone())
            }
        }
        struct Wire;
        impl ReplyContext for Wire {
            fn connection_id(&self) -> &str {
                "local-real-blender"
            }
            fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
        }
        let executable = std::env::var("CADRE_TEST_BLENDER").expect("set CADRE_TEST_BLENDER");
        let fixture = std::env::var("CADRE_TEST_BLENDER_GLB").expect("set CADRE_TEST_BLENDER_GLB");
        let original = std::fs::read(fixture).unwrap();
        let expected = hash(&original);
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("assets")).unwrap();
        std::fs::write(root.join("assets/source.glb"), &original).unwrap();
        let grant = root.to_string_lossy().into_owned();
        let authorizer = Arc::new(FsAuthorizer::new(
            Arc::new(move || vec![FsRootGrant::new("game", FsRootKind::Project, &grant)]),
            Arc::new(|_| Some(Role::Owner)),
        ));
        let router = Router::new(
            StudioAuthorizer::new(
                Arc::new(Sessions(root.to_string_lossy().into_owned())),
                authorizer.clone(),
            ),
            root.join("state"),
        );
        crate::plugins::ServicePlugin::set_enabled(&router, true);

        use crate::blender_tools as blender;
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(&root).unwrap();
        let root_key = serde_json::to_string(&(
            (meta.dev(), meta.ino()),
            hash(root.as_os_str().as_encoded_bytes()),
        ))
        .unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let engine = PathBuf::from(&executable);
        let (document, _) =
            blender::editors::convert(&engine, scratch.path(), &original, false, &|| Ok(()))
                .await
                .unwrap();
        let params = json!({"path":"assets/source.glb","expectedGameId":"real-blender-game","expectedVersion":expected,"thing":"crate"});
        let editor = router
            .0
            .editors
            .create_bound(&root_key, &params, &document, Some("blender-chat"))
            .unwrap();
        let id = editor["id"].as_str().unwrap();
        let path = router.0.editors.path(id).unwrap();
        let script = scratch.path().join("save.py");
        std::fs::write(&script,format!("import bpy\nbpy.ops.wm.open_mainfile(filepath={},load_ui=False,use_scripts=False)\nbpy.context.preferences.filepaths.save_version=0\nfor obj in bpy.context.scene.objects:\n if obj.type=='MESH':obj.scale=(2,2,2)\nbpy.ops.wm.save_as_mainfile(filepath={},compress=False)\n",serde_json::to_string(&path).unwrap(),serde_json::to_string(&path).unwrap())).unwrap();
        blender::process(
            &engine,
            scratch.path(),
            &[
                "-b",
                "--factory-startup",
                "--disable-autoexec",
                "--python-exit-code",
                "1",
                "--python",
                script.to_str().unwrap(),
            ],
            60,
            &|| Ok(()),
        )
        .await
        .unwrap();
        router.0.editors.poll().unwrap();
        router.0.editors.poll().unwrap();
        let mut call:PluginCall=serde_json::from_value(json!({"type":"plugin.call","pluginId":PLUGIN_ID,"contributionId":"cadre.3d-previewer.editor","instanceId":"tab","context":{"machineId":"m","workspacePath":root,"sessionId":"blender-chat"},"method":"blender.editor.history","params":{"expectedGameId":"real-blender-game"}})).unwrap();
        let saved = router
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap()["editors"][0]
            .clone();
        assert_eq!(saved["revision"], 1);
        assert_ne!(saved["savedVersion"], editor["savedVersion"]);
        assert!(!path.with_extension("blend1").exists());
        call.method = "blender.editor.saves".into();
        let feed = router
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap();
        let save_event = feed["rows"][0]["save"].clone();
        assert_eq!(feed["total"], 1);
        assert_eq!(feed["rows"][0]["editor"]["chatId"], "blender-chat");
        assert_eq!(save_event["version"], saved["savedVersion"]);
        call.method = "blender.editor.history".into();
        crate::plugins::ServicePlugin::set_enabled(&router, false);
        let restarted = Router::new(
            StudioAuthorizer::new(
                Arc::new(Sessions(root.to_string_lossy().into_owned())),
                authorizer,
            ),
            root.join("state"),
        );
        crate::plugins::ServicePlugin::set_enabled(&restarted, true);
        let history = restarted
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap();
        assert_eq!(history["editors"][0]["savedVersion"], saved["savedVersion"]);
        call.method = "blender.editor.saves".into();
        let after_restart = restarted
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap();
        assert_eq!(after_restart["rows"][0]["save"], save_event);
        call.method = "blender.editor.export".into();
        let mut export = params;
        export["id"] = json!(id);
        export["saveId"] = save_event["id"].clone();
        export["expectedSavedVersion"] = saved["savedVersion"].clone();
        export["executable"] = json!(executable);
        call.params = Some(export.clone());
        let result = restarted
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap();
        assert_eq!(
            result["report"]["editor"]["savedVersion"],
            saved["savedVersion"]
        );
        assert_eq!(result["report"]["saveEventId"], save_event["id"]);
        let correlated = restarted
            .0
            .editors
            .saves(&root_key, Some("blender-chat"), &json!({}))
            .unwrap();
        assert_eq!(correlated["rows"][0]["save"]["resultId"], result["id"]);
        assert_eq!(correlated["rows"][0]["save"]["status"], "reviewed");
        assert_eq!(result["sourceVersion"], expected);
        assert_eq!(
            hash(&std::fs::read(root.join("assets/source.glb")).unwrap()),
            expected
        );
        // A public source conflict refuses a new export without losing private custody.
        std::fs::remove_file(root.join("assets/source.glb")).unwrap();
        assert!(restarted
            .answer(&call, &Wire, 1, Arc::new(AtomicBool::new(false)))
            .await
            .is_err());
        let retained = restarted
            .0
            .editors
            .reopen(
                &root_key,
                &json!({"id":id,"expectedGameId":"real-blender-game"}),
            )
            .unwrap();
        assert_eq!(retained["savedVersion"], saved["savedVersion"]);
        println!(
            "REAL_RETAINED_BLENDER {}",
            json!({"savedRevision":saved["revision"],"savedVersion":saved["savedVersion"],"exportSha256":result["sha256"],"exportBytes":result["size"],"restartPreserved":true,"missingSourceExportRefused":true,"missingSourceCustodyReopen":true,"backgroundBackupsAbsent":true,"originalChat":"blender-chat","saveEvent":save_event,"correlatedExport":result["id"],"durableSaveRestartPreserved":true})
        );
    }

    /// The helper is staged from `plugins/` by `build.rs`. With the submodule checked out it must be
    /// the real script, byte for byte; it is empty only in a daemon built without the plugins, and
    /// never where `CADRE_REQUIRE_PLUGINS=1` (every CI workflow that fetches them) was set (#740).
    #[test]
    fn the_scene_helper_is_the_plugins_script_whenever_plugins_are_checked_out() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scene-assets.gd");
        match std::fs::read_to_string(&source) {
            Ok(script) => {
                assert!(
                    !HELPER.is_empty(),
                    "plugins/ is checked out, yet the helper is empty"
                );
                assert_eq!(HELPER, script, "the staged helper differs from plugins/");
            }
            Err(_) => {
                assert!(
                    std::env::var("CADRE_REQUIRE_PLUGINS").as_deref() != Ok("1"),
                    "plugins/ is required here and is missing"
                );
                assert!(
                    HELPER.is_empty(),
                    "no plugins/, yet a helper was compiled in"
                );
                eprintln!(
                    "[cadre] plugins/ is not checked out, so the scene helper is empty; \
                     with access, run: git submodule update --init plugins"
                );
            }
        }
    }
    #[test]
    fn group_categories_round_trip_without_breaking_legacy_groups() {
        let nodes = json!(["TreeTrunk", "TreeCanopy"]);
        let legacy = group_record(&json!({"name":"Tree"}), &nodes, "v1", None).unwrap();
        assert!(legacy.get("category").is_none());
        let saved = group_record(
            &json!({"name":"Tree", "category":"vegetation"}),
            &nodes,
            "v2",
            Some(&legacy),
        )
        .unwrap();
        assert_eq!(saved["category"], "vegetation");
        assert_eq!(saved["nodes"], nodes);
        assert_eq!(saved["fingerprint"], "v2");
        let updated = group_record(&json!({"name":"Tree"}), &nodes, "v3", Some(&saved)).unwrap();
        assert_eq!(updated["category"], "vegetation");
        assert!(group_record(
            &json!({"name":"Tree", "category":"unknown"}),
            &nodes,
            "v3",
            None
        )
        .is_err());
    }
    #[test]
    fn scene_snapshot_strips_scripts_fences_dependencies_and_changes_fingerprint() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("project.godot"), "config_version=5").unwrap();
        let source = "[gd_scene format=3]\n[ext_resource type=\"Script\" path=\"res://danger.gd\" id=\"1\"]\n[node name=\"Chest\" type=\"Node3D\"]\nscript = ExtResource(\"1\")\n";
        std::fs::write(project.path().join("chest.tscn"), source).unwrap();
        let mut a = Snapshot::default();
        a.add(project.path(), "chest.tscn").unwrap();
        assert!(!String::from_utf8(a.files["chest.tscn"].clone())
            .unwrap()
            .contains("ExtResource"));
        assert_eq!(a.files.len(), 1);
        assert_eq!(a.scripts, vec!["res://danger.gd"]);
        std::fs::write(
            project.path().join("chest.tscn"),
            source.replace("Chest", "Tree"),
        )
        .unwrap();
        let mut b = Snapshot::default();
        b.add(project.path(), "chest.tscn").unwrap();
        assert_ne!(a.fingerprint(), b.fingerprint());
        assert!(b.add(project.path(), "../outside.tres").is_err());
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(
            outside.path().join("outside.tres"),
            "[gd_resource type=\"Resource\" format=3]",
        )
        .unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                outside.path().join("outside.tres"),
                project.path().join("escape.tres"),
            )
            .unwrap();
            assert!(b.add(project.path(), "escape.tres").is_err());
        }
    }
    #[test]
    #[cfg(unix)]
    fn cache_does_not_follow_an_external_cadre_directory() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join(".cadre")).unwrap();
        assert!(directory(root.path(), ".cadre/scene-assets").is_err());
        assert!(!outside.path().join("scene-assets").exists());
    }
    #[test]
    #[cfg(unix)]
    fn cache_publication_replaces_symlink_without_modifying_its_target() {
        let cache = tempfile::tempdir().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), b"original").unwrap();
        let leaf = cache.path().join("preview.glb");
        std::os::unix::fs::symlink(outside.path(), &leaf).unwrap();
        write(&leaf, b"preview").unwrap();
        assert_eq!(std::fs::read(outside.path()).unwrap(), b"original");
        assert_eq!(std::fs::read(&leaf).unwrap(), b"preview");
        assert!(!std::fs::symlink_metadata(leaf)
            .unwrap()
            .file_type()
            .is_symlink());
    }
    #[tokio::test]
    #[ignore = "requires local Godot; run explicitly with CADRE_SCENE_GODOT_BIN"]
    async fn real_godot_extracts_geometry_materials_and_original_paths_without_scripts() {
        // Run when explicitly exercising the local Godot integration; CI does not ship Godot.
        let engine = std::env::var("CADRE_SCENE_GODOT_BIN")
            .expect("Set CADRE_SCENE_GODOT_BIN to run this explicit integration test");
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("project.godot"), "config_version=5\n").unwrap();
        let source = "[gd_scene format=3]\n[ext_resource type=\"Script\" path=\"res://danger.gd\" id=\"1\"]\n[sub_resource type=\"StandardMaterial3D\" id=\"mat\"]\nalbedo_color = Color(0.1,0.6,0.2,1)\n[sub_resource type=\"BoxMesh\" id=\"box\"]\n[node name=\"World\" type=\"Node3D\"]\nscript = ExtResource(\"1\")\n[node name=\"KeyChest\" type=\"StaticBody3D\" parent=\".\"]\n[node name=\"Lid\" type=\"MeshInstance3D\" parent=\"KeyChest\"]\nmesh = SubResource(\"box\")\nmaterial_override = SubResource(\"mat\")\n";
        std::fs::write(root.path().join("scene.tscn"), source).unwrap();
        std::fs::write(root.path().join("danger.gd"),"extends Node3D\nfunc _init():\n\tFileAccess.open(\"res://executed.txt\",FileAccess.WRITE).store_string(\"bad\")\n").unwrap();
        let mut snapshot = Snapshot::default();
        snapshot.add(root.path(), "scene.tscn").unwrap();
        let job = tempfile::tempdir().unwrap();
        snapshot.save(job.path()).unwrap();
        write(&job.path().join("project.godot"), "config_version=5\n").unwrap();
        write(&job.path().join("scene-assets.gd"), HELPER).unwrap();
        write(
            &job.path().join("request.json"),
            serde_json::to_vec(
                &json!({"scene":"scene.tscn","output":job.path(),"nodes":["KeyChest"]}),
            )
            .unwrap(),
        )
        .unwrap();
        let output = cadre_process::tokio_command(engine)
            .args(["--headless", "--path"])
            .arg(job.path())
            .args(["--script", "res://scene-assets.gd", "--"])
            .arg(job.path().join("request.json"))
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!job.path().join("executed.txt").exists());
        assert!(!root.path().join("executed.txt").exists());
        let manifest = read_json(&job.path().join("manifest.json")).unwrap();
        assert!(manifest["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["path"] == "KeyChest/Lid"));
        let glb = std::fs::read(job.path().join("preview.glb")).unwrap();
        let n = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let json: Value = serde_json::from_slice(&glb[20..20 + n]).unwrap();
        assert_eq!(json["meshes"].as_array().unwrap().len(), 1);
        assert!(json["nodes"].as_array().unwrap().iter().any(|n| {
            n["name"]
                .as_str()
                .is_some_and(|n| n.starts_with("CadreNode_"))
        }));
        assert!(
            json["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"][1]
                .as_f64()
                .unwrap()
                - json["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"][0]
                    .as_f64()
                    .unwrap()
                > 0.2
        );
    }
}
