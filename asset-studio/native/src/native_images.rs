//! Subscription image jobs retain bounded results; recovery never replays a charged turn.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use cadre_adapter::jsonrpc::{ClientHandlers, JsonRpcClient, Transport};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};

use super::native_files as files;
use super::native_process::{ImageLauncher, NativeLauncher};
use super::{StudioError, StudioResult};

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

const MAX_JOBS: usize = 16;
const PAGE: usize = 24 * 1024;
// Sixfold JSON escaping of all 16 maximum-size prompts plus bounded status fields.
const JOURNAL_LIMIT: u64 = 1024 * 1024;
const NOTICE: &str = "Uses your native Codex ChatGPT sign-in and included Codex limits. Image generations use included limits 3–5× faster on average. No API fallback. Cancelling cannot refund usage already consumed.";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    id: String,
    prompt: String,
    status: String,
    created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Image>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Image {
    bytes: usize,
    sha256: String,
    width: u32,
    height: u32,
}

pub(super) struct NativeImages {
    root: PathBuf,
    launcher: Arc<dyn ImageLauncher>,
    gate: tokio::sync::Mutex<()>,
    active: Mutex<HashMap<String, watch::Sender<bool>>>,
    probe: tokio::sync::Mutex<()>,
}
impl NativeImages {
    pub(super) fn new(root: PathBuf) -> Arc<Self> {
        Self::with_launcher(root, Arc::new(NativeLauncher))
    }
    fn with_launcher(root: PathBuf, launcher: Arc<dyn ImageLauncher>) -> Arc<Self> {
        Arc::new(Self {
            root,
            launcher,
            gate: tokio::sync::Mutex::new(()),
            active: Mutex::new(HashMap::new()),
            probe: tokio::sync::Mutex::new(()),
        })
    }
    pub(super) fn disable(&self) {
        for cancel in self.active.lock().unwrap().values() {
            cancel.send_replace(true);
        }
    }
    fn scope(workspace: &str) -> StudioResult<String> {
        let canonical = std::fs::canonicalize(workspace).map_err(files::io)?;
        Ok(digest(canonical.as_os_str().as_encoded_bytes()))
    }
    fn path(scope: &str, suffix: &str) -> PathBuf {
        PathBuf::from("native-images").join(scope).join(suffix)
    }
    fn load(&self, scope: &str) -> StudioResult<Vec<Job>> {
        let relative = Self::path(scope, "journal.json");
        // Absence is the only default. Corrupt, linked or oversized journals need inspection.
        match std::fs::symlink_metadata(self.root.join(&relative)) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(files::io(error)),
        }
        let bytes = files::read(&self.root, &relative, JOURNAL_LIMIT)?;
        let jobs: Vec<Job> = serde_json::from_slice(&bytes).map_err(files::io)?;
        if jobs.len() > MAX_JOBS
            || jobs
                .iter()
                .any(|j| uuid::Uuid::parse_str(&j.id).is_err() || j.prompt.len() > 8000)
        {
            return Err(files::io("Invalid native image journal."));
        }
        Ok(jobs)
    }
    fn save(&self, scope: &str, jobs: &[Job]) -> StudioResult<()> {
        std::fs::create_dir_all(&self.root).map_err(files::io)?;
        let bytes = serde_json::to_vec(jobs).map_err(files::io)?;
        if bytes.len() as u64 > JOURNAL_LIMIT {
            return Err(files::io(
                "The native image journal reached its size limit.",
            ));
        }
        files::write(&self.root, &Self::path(scope, "journal.json"), &bytes, true)
    }
    fn recover(&self, scope: &str, jobs: &mut [Job]) -> bool {
        let active = self.active.lock().unwrap();
        let mut changed = false;
        for job in jobs {
            if job.status == "running" && !active.contains_key(&format!("{scope}/{}", job.id)) {
                job.status = "interrupted".into();
                job.code = Some("OUTCOME_UNKNOWN".into());
                job.error=Some("The daemon restarted during this request. Usage may have been consumed. It was not replayed; start a new request explicitly.".into());
                changed = true;
            }
        }
        changed
    }
    pub(super) async fn call(
        self: &Arc<Self>,
        workspace: &str,
        method: &str,
        params: Value,
        supervisor: Arc<super::Supervisor>,
        generation: u64,
    ) -> StudioResult<Value> {
        let admitted = || {
            if supervisor.admits(generation) {
                Ok(())
            } else {
                Err(StudioError::recoverable(
                    "PLUGIN_DISABLED",
                    "Asset Studio was disabled; reopen it before continuing.",
                ))
            }
        };
        admitted()?;
        if !cfg!(any(unix, windows)) {
            return Err(StudioError::recoverable(
                "PLATFORM_UNSUPPORTED",
                "Native subscription images currently require macOS, Linux, or Windows.",
            ));
        }
        let scope = Self::scope(workspace)?;
        if method == "nativeImages.readiness" {
            let _probe = self.probe.lock().await;
            admitted()?;
            std::fs::create_dir_all(&self.root).map_err(files::io)?;
            let scratch = tempfile::tempdir_in(&self.root).map_err(files::io)?;
            let transport = self.launcher.launch(scratch.path())?;
            let mut wire = Wire::new(transport);
            let ready = wire.handshake().await?;
            return Ok(
                json!({"ready":true,"provider":"codex-chatgpt","plan":ready["account"]["planType"],"notice":NOTICE,"accountRevision":digest(&serde_json::to_vec(&ready["account"]).unwrap()),"accountLabel":ready["account"]["email"]}),
            );
        }
        let _guard = self.gate.lock().await;
        admitted()?;
        let mut jobs = self.load(&scope)?;
        if self.recover(&scope, &mut jobs) {
            self.save(&scope, &jobs)?;
        }
        if method == "nativeImages.list" {
            return Ok(json!({"jobs":jobs,"notice":NOTICE}));
        }
        if method == "nativeImages.start" {
            crate::toolbox_custody::check(Path::new(workspace), &params)?;
            if params["confirmed"] != true {
                return Err(StudioError::new("USAGE_CONFIRMATION_REQUIRED", NOTICE));
            }
            let prompt = params["prompt"]
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.len() <= 8000)
                .ok_or_else(|| StudioError::new("PROMPT_INVALID", "Use a prompt of 1–8000 bytes."))?
                .to_owned();
            if jobs.len() >= MAX_JOBS {
                return Err(StudioError::recoverable("RESULT_LIMIT","Discard a retained native image request before starting another (16 per workspace)."));
            }
            if !self.active.lock().unwrap().is_empty() {
                return Err(StudioError::recoverable(
                    "NATIVE_IMAGE_BUSY",
                    "A native image request is already running on this daemon.",
                ));
            }
            let id = uuid::Uuid::new_v4().to_string();
            let scratch_relative = Self::path(&scope, &format!("{id}/work"));
            let reference_bytes =
                if let Some(reference) = params.get("referenceId").and_then(Value::as_str) {
                    let existing = jobs
                        .iter()
                        .find(|j| j.id == reference && j.status == "completed")
                        .ok_or_else(|| {
                            StudioError::new(
                                "REFERENCE_INVALID",
                                "Choose a completed retained native image.",
                            )
                        })?;
                    Some(self.result(&scope, existing)?)
                } else if let Some(path) = params.get("referencePath").and_then(Value::as_str) {
                    let root = std::fs::canonicalize(workspace).map_err(files::io)?;
                    let path = Path::new(path);
                    let relative = if path.is_absolute() {
                        path.strip_prefix(&root).map_err(files::io)?
                    } else {
                        path
                    };
                    let bytes = files::read(&root, relative, files::MAX_IMAGE)?;
                    files::png(&bytes)?;
                    if params
                        .get("expectedReferenceSha256")
                        .is_some_and(|expected| {
                            expected.as_str() != Some(crate::gear_zero_api::digest(&bytes).as_str())
                        })
                    {
                        return Err(StudioError::recoverable(
                            "REFERENCE_CHANGED",
                            "The reviewed native image reference changed.",
                        ));
                    }
                    Some(bytes)
                } else {
                    None
                };
            let job = Job {
                id: id.clone(),
                prompt: prompt.clone(),
                status: "running".into(),
                created_at: cadre_daemon_support::timestamps::now_ms(),
                error: None,
                code: None,
                result: None,
            };
            jobs.push(job.clone());
            self.save(&scope, &jobs)?;
            // Journal admission is durable before allocating any job-owned files.
            files::write(
                &self.root,
                &scratch_relative.join(".job"),
                b"native image job",
                false,
            )?;
            let scratch = self
                .root
                .join(&scratch_relative)
                .canonicalize()
                .map_err(files::io)?;
            let reference = if let Some(bytes) = reference_bytes {
                files::write(
                    &self.root,
                    &scratch_relative.join("reference.png"),
                    &bytes,
                    false,
                )?;
                Some(scratch.join("reference.png"))
            } else {
                None
            };

            let (cancel, mut cancelled) = watch::channel(false);
            let key = format!("{scope}/{id}");
            self.active.lock().unwrap().insert(key.clone(), cancel);
            if !supervisor.admits(generation) {
                self.active
                    .lock()
                    .unwrap()
                    .get(&key)
                    .unwrap()
                    .send_replace(true);
            }
            let this = Arc::clone(self);
            let expected_account = params.get("expectedAccountRevision").cloned();
            let cancellation = cancelled.clone();
            tokio::spawn(async move {
                let work = async {
                    if *cancellation.borrow() || !supervisor.admits(generation) {
                        return Err(StudioError::recoverable(
                            "CANCELLED",
                            "The request was cancelled before launch.",
                        ));
                    }
                    let home = this
                        .launcher
                        .codex_home()
                        .canonicalize()
                        .map_err(files::io)?;
                    let transport = this.launcher.launch(&scratch)?;
                    let mut wire = Wire::new(transport);
                    let account = wire.handshake().await?;
                    if expected_account.as_ref().is_some_and(|expected| {
                        expected.as_str()
                            != Some(
                                digest(&serde_json::to_vec(&account["account"]).unwrap()).as_str(),
                            )
                    }) {
                        return Err(StudioError::recoverable("ACCOUNT_CHANGED", "The reviewed native Codex subscription changed. No image turn was started."));
                    }
                    if !supervisor.admits(generation) {
                        return Err(StudioError::recoverable(
                            "CANCELLED",
                            "Asset Studio was disabled before generation.",
                        ));
                    }
                    wire.image(&scratch, &home, &prompt, reference.as_deref(), || {
                        !*cancellation.borrow() && supervisor.admits(generation)
                    })
                    .await
                };
                let outcome = tokio::select! {
                    biased;
                    _=cancelled.changed()=>Err(StudioError::recoverable("CANCELLED","Cancelled. Usage may already have been consumed; no automatic retry.")),
                    result=tokio::time::timeout(Duration::from_secs(240),work)=> result.unwrap_or_else(|_|Err(StudioError::recoverable("NATIVE_IMAGE_TIMEOUT","The request timed out; usage may have been consumed. No automatic retry."))),
                };
                this.finish(&scope, &id, outcome).await;
                this.active.lock().unwrap().remove(&key);
            });
            return Ok(serde_json::to_value(job).unwrap());
        }
        let id = params["id"]
            .as_str()
            .ok_or_else(|| StudioError::new("JOB_REQUIRED", "Choose a native image request."))?;
        let index = jobs.iter().position(|j| j.id == id).ok_or_else(|| {
            StudioError::recoverable(
                "JOB_NOT_FOUND",
                "That native image request is not in this workspace.",
            )
        })?;
        match method {
            "nativeImages.get" => Ok(serde_json::to_value(&jobs[index]).unwrap()),
            "nativeImages.cancel" => {
                if let Some(cancel) = self.active.lock().unwrap().get(&format!("{scope}/{id}")) {
                    cancel.send_replace(true);
                }
                Ok(json!({"requested":true}))
            }
            "nativeImages.discard" => {
                if jobs[index].status == "running" {
                    return Err(StudioError::recoverable(
                        "NATIVE_IMAGE_BUSY",
                        "Cancel the running request and wait for it to settle before discarding.",
                    ));
                }
                // Remove only the fixed files owned by this UUID through held parent descriptors.
                for file in ["result.png", "work/reference.png", "work/.job"] {
                    files::remove(
                        &self.root,
                        &Self::path(&scope, &format!("{id}/{file}")),
                        false,
                    )?;
                }
                files::remove(&self.root, &Self::path(&scope, &format!("{id}/work")), true)?;
                files::remove(&self.root, &Self::path(&scope, id), true)?;
                jobs.remove(index);
                self.save(&scope, &jobs)?;
                Ok(json!({"discarded":true}))
            }
            "nativeImages.read" => {
                let image = jobs[index]
                    .result
                    .as_ref()
                    .filter(|_| jobs[index].status == "completed")
                    .ok_or_else(|| {
                        StudioError::recoverable(
                            "RESULT_UNAVAILABLE",
                            "This request has no completed image.",
                        )
                    })?;
                let offset = params["offset"].as_u64().unwrap_or(0);
                let bytes = files::read_range(
                    &self.root,
                    &Self::path(&scope, &format!("{id}/result.png")),
                    offset,
                    image.bytes as u64,
                    PAGE,
                )?;
                Ok(
                    json!({"offset":offset,"total":image.bytes,"sha256":image.sha256,"base64":base64::engine::general_purpose::STANDARD.encode(bytes)}),
                )
            }
            "nativeImages.place" => {
                let bytes = self.result(&scope, &jobs[index])?;
                if params["kind"] == "asset" && bytes.len() > 4 * 1024 * 1024 {
                    return Err(StudioError::recoverable("CATALOGUE_IMAGE_LIMIT","Game Assets imports are limited to 4 MiB. Download or resize this retained result in Studio before importing."));
                }
                let prefix = match params["kind"].as_str() {
                    Some("reference") => "references/generated",
                    Some("asset") => "assets/imported",
                    _ => {
                        return Err(StudioError::new(
                            "PLACEMENT_REQUIRED",
                            "Choose Reference or Game asset explicitly.",
                        ))
                    }
                };
                let game = params["game"].as_str().unwrap_or("");
                let mut path = PathBuf::from(game);
                path.push(format!("{prefix}/native-{id}.png"));
                files::write(Path::new(workspace), &path, &bytes, false)?;
                Ok(
                    json!({"path":path.to_string_lossy(),"kind":params["kind"],"message":"Copied explicitly. Requirement bindings, Final declarations and runtime integration are unchanged."}),
                )
            }
            _ => Err(StudioError::new(
                "UNKNOWN_METHOD",
                "Unknown native image method.",
            )),
        }
    }
    fn result(&self, scope: &str, job: &Job) -> StudioResult<Vec<u8>> {
        let image = job
            .result
            .as_ref()
            .filter(|_| job.status == "completed")
            .ok_or_else(|| {
                StudioError::recoverable(
                    "RESULT_UNAVAILABLE",
                    "This request has no completed image result.",
                )
            })?;
        let bytes = files::read(
            &self.root,
            &Self::path(scope, &format!("{}/result.png", job.id)),
            files::MAX_IMAGE,
        )?;
        if bytes.len() != image.bytes || digest(&bytes) != image.sha256 {
            return Err(files::io(
                "The retained image changed; it was not imported.",
            ));
        }
        Ok(bytes)
    }
    async fn finish(&self, scope: &str, id: &str, outcome: StudioResult<Vec<u8>>) {
        let _guard = self.gate.lock().await;
        let result = (|| -> StudioResult<()> {
            let mut jobs = self.load(scope)?;
            let job = jobs
                .iter_mut()
                .find(|j| j.id == id)
                .ok_or_else(|| files::io("The request journal changed."))?;
            match outcome {
                Ok(bytes) => {
                    let (width, height) = files::png(&bytes)?;
                    files::write(
                        &self.root,
                        &Self::path(scope, &format!("{id}/result.png")),
                        &bytes,
                        false,
                    )?;
                    job.result = Some(Image {
                        bytes: bytes.len(),
                        sha256: digest(&bytes),
                        width,
                        height,
                    });
                    job.status = "completed".into();
                }
                Err(e) => {
                    job.status = if e.code == "CANCELLED" {
                        "cancelled"
                    } else {
                        "failed"
                    }
                    .into();
                    job.error = Some(e.message);
                    job.code = Some(e.code);
                }
            }
            self.save(scope, &jobs)
        })();
        if let Err(error) = result {
            eprintln!(
                "native image request {id} could not settle durably: {}",
                error.message
            );
        }
    }
}

struct Wire {
    client: Arc<JsonRpcClient>,
    events: mpsc::Receiver<(String, Value)>,
}
impl Drop for Wire {
    fn drop(&mut self) {
        self.client.close();
    }
}
impl Wire {
    fn new(transport: Arc<dyn Transport>) -> Self {
        let client = JsonRpcClient::new(Arc::clone(&transport));
        let (send, events) = mpsc::channel(32);
        let denied = Arc::clone(&transport);
        client.start(ClientHandlers {
            on_notification:Box::new(move|method,params|{
                if matches!(method,"item/completed"|"turn/completed") && send.try_send((method.to_owned(),params.clone())).is_err(){transport.close();}
            }),
            // A drawing has no shell, patch, external tool or interactive approval authority.
            on_server_request:Box::new(move|id,_,_|denied.send(&json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Native image jobs deny interactive tools and approvals."}}))),
        });
        Self { client, events }
    }
    async fn request(&self, method: &str, params: Value) -> StudioResult<Value> {
        tokio::time::timeout(Duration::from_secs(20), self.client.request(method, params))
            .await
            .map_err(|_| {
                StudioError::recoverable("CODEX_TIMEOUT", "Codex did not answer. No API fallback.")
            })?
            .map_err(|e| {
                StudioError::recoverable("CODEX_PROTOCOL", e.chars().take(2000).collect::<String>())
            })
    }
    async fn handshake(&mut self) -> StudioResult<Value> {
        self.request("initialize",json!({"clientInfo":{"name":"cadre-native-images","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}})).await?;
        self.client.notify("initialized", json!({}));
        let account = self
            .request("account/read", json!({"refreshToken":false}))
            .await?;
        if account["account"]["type"] != "chatgpt" {
            return Err(StudioError::recoverable("CHATGPT_SIGN_IN_REQUIRED","Sign in to the native Codex CLI with ChatGPT. API-key accounts are not used by this route."));
        }
        let capabilities = self
            .request("modelProvider/capabilities/read", json!({}))
            .await?;
        if capabilities["imageGeneration"] != true {
            return Err(StudioError::recoverable("NATIVE_IMAGES_UNAVAILABLE","This native Codex account/provider does not advertise built-in image generation. Update Codex or check your account; no API fallback."));
        }
        Ok(account)
    }
    async fn image(
        &mut self,
        cwd: &Path,
        home: &Path,
        prompt: &str,
        reference: Option<&Path>,
        admitted: impl Fn() -> bool,
    ) -> StudioResult<Vec<u8>> {
        let thread=self.request("thread/start",json!({"cwd":cwd,"modelProvider":"openai","approvalPolicy":"never","sandbox":"read-only","ephemeral":true,"experimentalRawEvents":false,
            "config":{"model_provider":"openai","forced_login_method":"chatgpt","web_search":"disabled","features":{"image_generation":true,"shell_tool":false,"unified_exec":false,"multi_agent":false,"apps":false,"plugins":false,"hooks":false,"codex_hooks":false,"plugin_hooks":false},"mcp_servers":{}},
            "baseInstructions":"Make exactly one static PNG using only the built-in image generation tool. Never use shell commands, read project files, change files, call other tools, or ask questions. The image must be at most 4096 pixels per side. Return done after generating it."})).await?;
        let thread_id = thread["thread"]["id"]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 128
                    && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
            .ok_or_else(|| {
                StudioError::new(
                    "CODEX_PROTOCOL",
                    "Codex returned an invalid thread identity.",
                )
            })?
            .to_owned();
        // Check the effective thread catalog; inherited MCP tools must not remain usable.
        let inventory = self
            .request(
                "mcpServerStatus/list",
                json!({"threadId":thread_id,"limit":1,"detail":"toolsAndAuthOnly"}),
            )
            .await?;
        if inventory["data"]
            .as_array()
            .is_none_or(|data| !data.is_empty())
            || !inventory["nextCursor"].is_null()
        {
            return Err(StudioError::recoverable("NATIVE_IMAGE_TOOLS_ACTIVE","This Codex setup still exposes external MCP servers to the image thread. Use a native Codex setup without external servers; no image turn or API fallback was started."));
        }
        let mut input = vec![
            json!({"type":"text","text":format!("Generate exactly one PNG with your built-in image generation tool. {}\n{prompt}",if reference.is_some(){"Edit the attached reference, preserving what the prompt does not ask to change."}else{""})}),
        ];
        if let Some(path) = reference {
            input.push(json!({"type":"localImage","path":path}));
        }
        if !admitted() {
            return Err(StudioError::recoverable(
                "CANCELLED",
                "Cancelled before submitting an image turn.",
            ));
        }
        let turn = self
            .request("turn/start", json!({"threadId":thread_id,"input":input}))
            .await?;
        let turn_id = turn["turn"]["id"]
            .as_str()
            .ok_or_else(|| StudioError::new("CODEX_PROTOCOL", "Codex returned no turn identity."))?
            .to_owned();
        let mut saved = None;
        let mut count = 0;
        while let Some((method, params)) = self.events.recv().await {
            if params["threadId"] != thread_id {
                continue;
            }
            if method == "turn/completed" {
                if params["turn"]["id"] != turn_id {
                    continue;
                }
                if params["turn"]["status"] != "completed" {
                    return Err(StudioError::recoverable("NATIVE_IMAGE_FAILED","Codex did not complete this image request. Usage may have been consumed; no automatic retry."));
                }
                return saved.ok_or_else(||StudioError::recoverable("NATIVE_IMAGE_MISSING","Codex completed without a retained imageGeneration result. No output-directory guessing or API fallback."));
            }
            if params["turnId"] != turn_id || params["item"]["type"] != "imageGeneration" {
                continue;
            }
            count += 1;
            if count > 1 {
                return Err(StudioError::recoverable("NATIVE_IMAGE_COUNT","Codex returned more than the requested single image. Inspect native Codex; no result was chosen automatically."));
            }
            let item = &params["item"];
            if item["failure"]["type"] == "usageLimitExceeded" {
                return Err(StudioError::recoverable("USAGE_LIMIT_EXCEEDED",format!("Codex image usage limit reached. Reset time: {}. Check native Codex before starting another request; no API fallback.",item["failure"]["resetsAt"])));
            }
            if item["status"] != "completed" {
                return Err(StudioError::recoverable(
                    "NATIVE_IMAGE_FAILED",
                    "The built-in Codex image tool failed; no API fallback.",
                ));
            }
            let path = Path::new(item["savedPath"].as_str().ok_or_else(|| {
                StudioError::new(
                    "NATIVE_IMAGE_MISSING",
                    "This Codex version did not provide an image savedPath. Update Codex.",
                )
            })?);
            let root = home.join("generated_images").join(&thread_id);
            let relative = path.strip_prefix(&root).map_err(|_| {
                StudioError::new(
                    "NATIVE_IMAGE_PATH",
                    "Codex returned an image outside this thread's generated-images folder.",
                )
            })?;
            // Root all checks at the captured Codex home, including generated_images/thread.
            let relative = PathBuf::from("generated_images")
                .join(&thread_id)
                .join(relative);
            let bytes = files::read(home, &relative, files::MAX_IMAGE)?;
            files::png(&bytes)?;
            saved = Some(bytes);
        }
        Err(StudioError::recoverable("CODEX_CLOSED","Codex closed before the image request settled. Usage may have been consumed; no automatic retry."))
    }
}

#[cfg(all(test, any(unix, windows)))]
#[path = "native_images_tests.rs"]
mod tests;
