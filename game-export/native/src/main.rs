//! Native Rust plugin worker for `cadre.game-export`.
//!
//! Local-only, bounded static web output review and ZIP export. Native filesystem capture runs on
//! macOS; other platforms return the recoverable `PLATFORM_UNSUPPORTED` error identically to the
//! former in-daemon router.

#[cfg(target_os = "macos")]
mod capture;
#[cfg(target_os = "macos")]
mod font_subset;
#[cfg(target_os = "macos")]
mod glb;
#[cfg(target_os = "macos")]
mod phone;
#[cfg(target_os = "macos")]
mod reachability;
#[cfg(target_os = "macos")]
mod slim;
#[cfg(target_os = "macos")]
mod touch;
#[cfg(target_os = "macos")]
mod touch_controls;

use async_trait::async_trait;
use cadre_plugin_sdk::{
    serve, CallRequest, CallResponse, DeliveredEvent, NativePlugin, PluginContext, PluginError,
    PluginManifestInfo,
};
#[cfg(not(target_os = "macos"))]
use cadre_plugin_studio_common::StudioError;

const PLUGIN_ID: &str = "cadre.game-export";
const SERVICE_ID: &str = "cadre.game-export.service";

#[cfg(target_os = "macos")]
mod platform {
    use std::collections::HashMap;
    use std::fs::File;
    use std::io::{Read, Seek, SeekFrom};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    };
    use std::time::{Duration, Instant};

    use base64::Engine;
    use cadre_plugin_sdk::CallRequest;
    use cadre_plugin_studio_common::{require_local_owner, StudioError, StudioResult};
    use serde_json::{json, Value};

    use super::{capture, phone, slim, touch};

    const CHUNK: usize = 256 * 1024;
    const DEADLINE: Duration = Duration::from_secs(30);
    const LIFETIME: Duration = Duration::from_secs(10 * 60);

    pub struct State {
        pending: Mutex<HashMap<uuid::Uuid, (String, Arc<AtomicBool>)>>,
        archives: Mutex<HashMap<String, Arc<Held>>>,
        jobs: Arc<tokio::sync::Semaphore>,
        sweeper: OnceLock<()>,
    }

    struct Held {
        archive: Mutex<capture::Archive>,
        #[allow(dead_code)]
        root: Arc<File>,
        workspace: String,
        session_id: Option<String>,
        owner: String,
        expires: Instant,
    }

    struct Admission {
        state: Arc<State>,
        id: uuid::Uuid,
        cancel: Arc<AtomicBool>,
    }

    impl Admission {
        fn new(state: Arc<State>, owner: &str) -> Self {
            let id = uuid::Uuid::new_v4();
            let cancel = Arc::new(AtomicBool::new(false));
            state
                .pending
                .lock()
                .unwrap()
                .insert(id, (owner.into(), Arc::clone(&cancel)));
            Self { state, id, cancel }
        }

        fn check(&self) -> StudioResult<()> {
            if self.cancel.load(Ordering::SeqCst) {
                Err(export_error("Export cancelled. Review again."))
            } else {
                Ok(())
            }
        }
    }

    impl Drop for Admission {
        fn drop(&mut self) {
            self.cancel.store(true, Ordering::SeqCst);
            self.state.pending.lock().unwrap().remove(&self.id);
        }
    }

    fn export_error(message: &str) -> StudioError {
        StudioError::recoverable("GAME_EXPORT", message)
    }

    impl State {
        pub fn new() -> Arc<Self> {
            Arc::new(Self {
                pending: Mutex::new(HashMap::new()),
                archives: Mutex::new(HashMap::new()),
                jobs: Arc::new(tokio::sync::Semaphore::new(2)),
                sweeper: OnceLock::new(),
            })
        }

        fn start_sweeper(self: &Arc<Self>) {
            self.sweeper.get_or_init(|| {
                let weak = Arc::downgrade(self);
                tokio::spawn(async move {
                    let mut timer = tokio::time::interval(Duration::from_secs(30));
                    loop {
                        timer.tick().await;
                        let Some(state) = weak.upgrade() else {
                            break;
                        };
                        state
                            .archives
                            .lock()
                            .unwrap()
                            .retain(|_, a| a.expires > Instant::now());
                    }
                });
            });
        }

        pub fn on_disconnect(&self, connection_id: &str) {
            for (owner, cancel) in self.pending.lock().unwrap().values() {
                if owner == connection_id {
                    cancel.store(true, Ordering::SeqCst);
                }
            }
            self.archives
                .lock()
                .unwrap()
                .retain(|_, a| a.owner != connection_id);
        }

        async fn job<T: Send + 'static>(
            &self,
            work: impl FnOnce() -> StudioResult<T> + Send + 'static,
        ) -> StudioResult<T> {
            let permit = self
                .jobs
                .clone()
                .try_acquire_owned()
                .map_err(|_| export_error("Another export is busy. Try again."))?;
            tokio::time::timeout(
                DEADLINE,
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    work()
                }),
            )
            .await
            .map_err(|_| export_error("Export timed out. Review a smaller local output."))?
            .map_err(|_| export_error("Export could not finish."))?
        }

        pub async fn handle(self: &Arc<Self>, req: &CallRequest) -> StudioResult<Value> {
            require_local_owner(
                req,
                "local-only",
                "Game Export requires the local machine owner.",
            )
            .map_err(|_| export_error("Game Export requires the local machine owner."))?;
            if !req.can_write {
                return Err(export_error("The local owner is required."));
            }
            self.start_sweeper();
            let conn = req.caller.connection_id.as_deref().unwrap_or("");
            let admission = Admission::new(Arc::clone(self), conn);
            admission.check()?;

            match req.method.as_str() {
                "export.review" => {
                    let directory = req.params["directory"]
                        .as_str()
                        .ok_or_else(|| export_error("Choose an output directory."))?
                        .to_string();
                    let slim = match req.params.get("slim") {
                        None | Some(Value::Bool(false)) => false,
                        Some(Value::Bool(true)) => true,
                        _ => return Err(export_error("Choose whether to slim this output.")),
                    };
                    capture::relative(&directory).map_err(|e| export_error(&e.to_string()))?;
                    let workspace = req.workspace.clone();
                    let root = self
                        .job(move || {
                            rustix::fs::open(
                                workspace.as_str(),
                                rustix::fs::OFlags::RDONLY
                                    | rustix::fs::OFlags::DIRECTORY
                                    | rustix::fs::OFlags::NOFOLLOW
                                    | rustix::fs::OFlags::CLOEXEC,
                                rustix::fs::Mode::empty(),
                            )
                            .map(|fd| Arc::new(File::from(fd)))
                            .map_err(|_| export_error("The project directory could not be opened."))
                        })
                        .await?;
                    admission.check()?;
                    {
                        let mut archives = self.archives.lock().unwrap();
                        archives.retain(|_, a| a.expires > Instant::now());
                        if archives.len() >= 4 {
                            return Err(export_error(
                                "Four reviews are retained. Release one or wait ten minutes.",
                            ));
                        }
                    }
                    let capture_root = Arc::clone(&root);
                    let cancel = Arc::clone(&admission.cancel);
                    let archive = self
                        .job(move || {
                            capture::Archive::create(&capture_root, &directory, &cancel)
                                .and_then(|archive| {
                                    let archive = if slim {
                                        slim::apply(archive, &cancel)?
                                    } else {
                                        archive
                                    };
                                    phone::apply(touch::apply(archive, &cancel)?, &cancel)
                                })
                                .map_err(|e| {
                                    if e.kind() == std::io::ErrorKind::InvalidInput {
                                        export_error(&e.to_string())
                                    } else {
                                        export_error("Output could not be read safely. Symlinks and special files are unsupported.")
                                    }
                                })
                        })
                        .await?;
                    admission.check()?;
                    let review = archive.review.clone();
                    let mut archives = self.archives.lock().unwrap();
                    archives.retain(|_, a| a.expires > Instant::now());
                    if archives.len() >= 4 {
                        return Err(export_error(
                            "Four reviews are retained. Release one first.",
                        ));
                    }
                    archives.insert(
                        review.id.clone(),
                        Arc::new(Held {
                            archive: Mutex::new(archive),
                            root,
                            workspace: req.workspace.clone(),
                            session_id: req.caller.session_id.clone(),
                            owner: conn.to_owned(),
                            expires: Instant::now() + LIFETIME,
                        }),
                    );
                    Ok(json!({ "review": review }))
                }
                "export.release" | "export.chunk" => {
                    let id = req.params["id"]
                        .as_str()
                        .ok_or_else(|| export_error("Review the output again."))?;
                    let held = {
                        let mut archives = self.archives.lock().unwrap();
                        archives.retain(|_, a| a.expires > Instant::now());
                        archives
                            .get(id)
                            .cloned()
                            .filter(|a| {
                                a.owner == conn
                                    && a.workspace == req.workspace
                                    && a.session_id == req.caller.session_id
                            })
                            .ok_or_else(|| {
                                export_error(
                                    "This review expired or belongs to another project or connection.",
                                )
                            })?
                    };
                    admission.check()?;
                    if req.method == "export.release" {
                        self.archives.lock().unwrap().remove(id);
                        return Ok(json!({ "released": true }));
                    }
                    let offset = req.params["offset"]
                        .as_u64()
                        .ok_or_else(|| export_error("Invalid archive offset."))?;
                    let value = self
                        .job(move || {
                            if held.expires <= Instant::now() {
                                return Err(export_error("This review expired. Review again."));
                            }
                            let mut archive = held.archive.lock().unwrap();
                            let total = archive.review.zip_bytes;
                            if offset > total || offset % CHUNK as u64 != 0 {
                                return Err(export_error("Invalid archive offset."));
                            }
                            archive
                                .file
                                .seek(SeekFrom::Start(offset))
                                .map_err(|_| export_error("Archive unavailable."))?;
                            let mut bytes = vec![0; CHUNK.min((total - offset) as usize)];
                            archive
                                .file
                                .read_exact(&mut bytes)
                                .map_err(|_| export_error("Archive unavailable."))?;
                            Ok(json!({
                                "id": archive.review.id,
                                "offset": offset,
                                "total": total,
                                "sha256": archive.review.sha256,
                                "base64": base64::engine::general_purpose::STANDARD.encode(bytes),
                            }))
                        })
                        .await?;
                    admission.check()?;
                    Ok(value)
                }
                _ => Err(export_error("Unsupported Game Export request.")),
            }
        }
    }
}

struct GameExportPlugin {
    #[cfg(target_os = "macos")]
    state: std::sync::Arc<platform::State>,
}

impl GameExportPlugin {
    fn new() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            state: platform::State::new(),
        }
    }
}

#[async_trait]
impl NativePlugin for GameExportPlugin {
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
        _ctx: &PluginContext,
        req: CallRequest,
    ) -> Result<CallResponse, PluginError> {
        #[cfg(target_os = "macos")]
        {
            let value = self.state.handle(&req).await.map_err(PluginError::from)?;
            Ok(CallResponse::json(value))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = req;
            Err(StudioError::recoverable(
                "PLATFORM_UNSUPPORTED",
                "Game Export currently requires the macOS desktop.",
            )
            .into())
        }
    }

    async fn on_event(&self, _ctx: &PluginContext, event: DeliveredEvent) {
        #[cfg(target_os = "macos")]
        if event.topic == "connection.closed" {
            if let Some(conn) = event.payload.get("connectionId").and_then(|v| v.as_str()) {
                self.state.on_disconnect(conn);
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = event;
    }
}

#[tokio::main]
async fn main() {
    if let Err(err) = serve(GameExportPlugin::new()).await {
        eprintln!("[cadre-plugin-game-export] fatal: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_info_identifies_game_export_service() {
        let plugin = GameExportPlugin::new();
        let info = plugin.info();
        assert_eq!(info.plugin_id, PLUGIN_ID);
        assert_eq!(info.services, vec![SERVICE_ID.to_owned()]);
    }
}
