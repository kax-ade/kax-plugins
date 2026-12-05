//! Owner-authorized named Web move films. Rust owns processes, cache and attachment bytes.
#[path = "source.rs"]
mod source;
use base64::Engine;
use cadre_plugin_studio_common::node_supervisor::package_service_entry;
use cadre_plugin_studio_common::owned_child::OwnedChild;
use cadre_plugin_studio_common::{filtered_service_env, sha256_hex, StudioError, StudioResult};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
type Result<T> = StudioResult<T>;
fn error(message: impl Into<String>) -> StudioError {
    StudioError::recoverable("MOVE_FILM", message.into())
}
fn io(e: impl std::fmt::Display) -> StudioError {
    error(e.to_string())
}
fn hash(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}
fn text<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    p[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 2000)
        .ok_or_else(|| error(format!("Missing {key}.")))
}
#[derive(Clone)]
pub struct Manager(Arc<Inner>);
struct Inner {
    cache: PathBuf,
    node_path: Mutex<Option<PathBuf>>,
    startup_error: Option<String>,
    jobs: Mutex<HashMap<String, Arc<Job>>>,
    serial: Arc<tokio::sync::Semaphore>,
    enabled: AtomicBool,
    epoch: AtomicU64,
}
struct Job {
    workspace: String,
    source: source::Source,
    id: String,
    start: String,
    changes: Value,
    dir: PathBuf,
    cancel: AtomicBool,
    seen: Mutex<Instant>,
    created: Instant,
    status: Mutex<Value>,
}
impl Job {
    fn cancelled(&self) -> bool {
        if self.seen.lock().unwrap().elapsed() > Duration::from_secs(5) {
            self.cancel.store(true, Ordering::SeqCst);
        }
        self.cancel.load(Ordering::SeqCst)
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
impl Manager {
    pub fn new(state: PathBuf) -> Self {
        let cache_root = state.join("move-films");
        let startup_error = cleanup_cache(&cache_root).err().map(|e| e.message);
        Self(Arc::new(Inner {
            cache: cache_root.join(cache_run_id()),
            node_path: Mutex::new(None),
            startup_error,
            jobs: Mutex::new(HashMap::new()),
            serial: Arc::new(tokio::sync::Semaphore::new(1)),
            enabled: AtomicBool::new(true),
            epoch: AtomicU64::new(0),
        }))
    }

    pub fn set_node_path(&self, path: PathBuf) {
        *self.0.node_path.lock().unwrap() = Some(path);
    }
    pub fn cancel_all(&self) {
        let mut jobs = self.0.jobs.lock().unwrap();
        self.0.enabled.store(false, Ordering::SeqCst);
        self.0.epoch.fetch_add(1, Ordering::SeqCst);
        for job in jobs.values() {
            job.cancel.store(true, Ordering::SeqCst);
        }
        jobs.clear();
    }
    pub fn enable(&self) {
        self.0.enabled.store(true, Ordering::SeqCst);
    }
    pub fn writes(plugin: &str, method: &str) -> Option<bool> {
        Self::handles(plugin, method).then_some(matches!(
            method,
            "film.start" | "film.cancel" | "film.request"
        ))
    }
    pub fn handles(plugin: &str, method: &str) -> bool {
        plugin == "cadre.game-design"
            && matches!(
                method,
                "film.list"
                    | "film.inspect"
                    | "film.start"
                    | "film.status"
                    | "film.cancel"
                    | "film.image"
                    | "film.request"
            )
    }
    pub async fn call(
        &self,
        workspace: &str,
        owner: bool,
        method: &str,
        p: Value,
    ) -> Result<Value> {
        if !self.0.enabled.load(Ordering::SeqCst) {
            return Err(error("Game Design is disabled."));
        }
        let epoch = self.0.epoch.load(Ordering::SeqCst);
        match method {
            "film.list" => source::list(workspace, &p, owner),
            "film.inspect" => Ok(source::inspect(workspace, &p)?.info),
            "film.start" => {
                if !owner || p["allowScripts"] != true {
                    return Err(error("Only the machine owner can explicitly approve running game scripts for filming."));
                }
                if !cfg!(any(target_os = "macos", windows)) {
                    return Err(error(
                        "Native move capture currently requires a macOS or Windows daemon.",
                    ));
                }
                if let Some(message) = &self.0.startup_error {
                    return Err(error(format!("Move cache cleanup failed: {message}")));
                }
                let source = source::inspect(workspace, &p)?;
                if source.info["token"] != p["expectedSnapshot"] {
                    return Err(error(
                        "The game/build changed. Reload explicitly before filming.",
                    ));
                }
                let start = text(&p, "start")?.to_owned();
                let movement = source.info["moves"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|m| m["start"] == start)
                    .ok_or_else(|| error("Choose a declared named move."))?
                    .clone();
                let changes = source.changes(&p)?;
                let permit = self
                    .0
                    .serial
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| error("Another move is filming. Wait or cancel it first."))?;
                let id = uuid::Uuid::new_v4().to_string();
                let cache = &self.0.cache;
                std::fs::create_dir_all(cache).map_err(io)?;
                let dir = cache.join(&id);
                std::fs::create_dir(&dir).map_err(io)?;
                let job = Arc::new(Job {
                    workspace: workspace.into(),
                    source,
                    id: id.clone(),
                    start,
                    changes,
                    dir,
                    cancel: AtomicBool::new(false),
                    seen: Mutex::new(Instant::now()),
                    created: Instant::now(),
                    status: Mutex::new(json!({"state":"filming","frames":0})),
                });
                {
                    let mut jobs = self.0.jobs.lock().unwrap();
                    if !self.0.enabled.load(Ordering::SeqCst)
                        || self.0.epoch.load(Ordering::SeqCst) != epoch
                    {
                        return Err(error(
                            "Game Design changed while filming was being prepared.",
                        ));
                    }
                    cache_job(&mut jobs, job.clone())?;
                }
                let manager = self.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let result = manager.capture(&job, &movement).await;
                    *job.status.lock().unwrap() = match result {
                        Ok(metadata) => metadata,
                        Err(e) => {
                            json!({"state":if job.cancelled(){"cancelled"}else{"failed"},"frames":0,"error":e.message})
                        }
                    };
                    let _ = std::fs::remove_dir_all(job.dir.join("playable"));
                    let _ = std::fs::remove_dir_all(job.dir.join("profile"));
                    let _ = std::fs::remove_dir_all(job.dir.join("home"));
                });
                Ok(json!({"id":id,"state":"filming","frames":0}))
            }
            "film.status" | "film.cancel" | "film.image" | "film.request" => {
                let id = text(&p, "id")?;
                let job = self
                    .0
                    .jobs
                    .lock()
                    .unwrap()
                    .get(id)
                    .cloned()
                    .ok_or_else(|| error("Film is no longer cached. Film the move again."))?;
                if job.workspace != workspace
                    || job.source.info["gameId"] != p["expectedGameId"]
                    || job.source.info["thing"] != p["thing"]
                    || job.source.info["token"] != p["expectedSnapshot"]
                {
                    return Err(error(
                        "This film belongs to another workspace/thing/snapshot.",
                    ));
                }
                if method == "film.cancel" {
                    if !owner {
                        return Err(error("Only the owner can cancel running game scripts."));
                    }
                    job.cancel.store(true, Ordering::SeqCst);
                    return Ok(json!({"state":"cancelling"}));
                }
                if method == "film.status" && owner {
                    *job.seen.lock().unwrap() = Instant::now();
                }
                if let Err(e) = job.source.current() {
                    job.cancel.store(true, Ordering::SeqCst);
                    return Err(e);
                }
                let status = job.status.lock().unwrap().clone();
                if method == "film.status" {
                    return Ok(
                        json!({"id":job.id,"start":job.start,"changes":job.changes,"status":status}),
                    );
                }
                if status["state"] != "ready" {
                    return Err(error("The film is not ready."));
                }
                if method == "film.request" {
                    return correction(&job, &p);
                }
                let frame = p["frame"]
                    .as_u64()
                    .filter(|n| *n < 30)
                    .ok_or_else(|| error("Choose a captured frame."))?;
                let bytes = frame_bytes(&job, frame)?;
                let offset = p["offset"].as_u64().unwrap_or(0) as usize;
                if offset >= bytes.len() {
                    return Err(error("Invalid frame chunk offset."));
                }
                Ok(
                    json!({"id":job.id,"frame":frame,"offset":offset,"size":bytes.len(),"version":hash(&bytes),"mime":"image/png","base64":base64::engine::general_purpose::STANDARD.encode(&bytes[offset..(offset+16384).min(bytes.len())])}),
                )
            }
            _ => Err(error("Unknown film method.")),
        }
    }
    async fn capture(&self, job: &Job, movement: &Value) -> Result<Value> {
        if job.cancelled() {
            return Err(error("Filming cancelled."));
        }
        let playable = job.dir.join("playable");
        std::fs::create_dir(&playable).map_err(io)?;
        job.source.freeze(&playable, &job.changes)?;
        std::fs::write(
            job.dir.join("input.json"),
            serde_json::to_vec(&json!({"start":job.start,"box":movement["box"]})).map_err(io)?,
        )
        .map_err(io)?;
        let node_path = self
            .0
            .node_path
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| error("Configure Node.js in machine settings before filming."))?;
        let (service_dir, script) = package_service_entry("service.mjs")
            .map_err(|_| error("Install the updated Game Design package before filming."))?;
        let script = std::path::absolute(&script).map_err(io)?;
        let service_dir = std::path::absolute(&service_dir).map_err(io)?;
        if job.cancelled() {
            return Err(error("Filming cancelled."));
        }
        let chrome = chrome()?;
        let home = job.dir.join("home");
        std::fs::create_dir(&home).map_err(io)?;
        let profile = job.dir.join("profile");
        let log = std::fs::File::create(job.dir.join("browser.log")).map_err(io)?;
        let mut command = cadre_process::tokio_command(chrome);
        command
            .args([
                "--headless=new",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--remote-debugging-port=0",
                "--remote-debugging-address=127.0.0.1",
            ])
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("about:blank")
            .env_clear()
            .envs(filtered_service_env(std::env::vars()))
            .env("HOME", &home)
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().map_err(io)?)
            .stderr(log)
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command
            .env("USERPROFILE", &home)
            .env("TEMP", &home)
            .env("TMP", &home)
            .creation_flags(0x0800_0000);
        let mut browser = OwnedChild::spawn(command).map_err(io)?;
        let port=tokio::time::timeout(Duration::from_secs(20),async{
            loop{
                if job.cancelled(){return Err(error("Filming cancelled."));}
                if let Ok(port)=std::fs::read_to_string(profile.join("DevToolsActivePort")){if let Some(port)=port.lines().next().and_then(|p|p.parse::<u16>().ok()){return Ok(port);}}
                tokio::select!{_ = browser.wait()=>return Err(error("Chrome failed to start.")),_ = tokio::time::sleep(Duration::from_millis(50))=>{}}
            }
        }).await.map_err(|_|error("Chrome startup timed out."))??;
        if job.cancelled() {
            return Err(error("Filming cancelled."));
        }
        let log = std::fs::File::create(job.dir.join("worker.log")).map_err(io)?;
        let mut command = cadre_process::tokio_command(node_path);
        command
            .arg(script)
            .arg("--film-worker")
            .arg(&job.dir)
            .arg(format!("http://127.0.0.1:{port}"))
            .current_dir(service_dir)
            .env_clear()
            .envs(filtered_service_env(std::env::vars()))
            .env("HOME", &home)
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().map_err(io)?)
            .stderr(log)
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command
            .env("USERPROFILE", &home)
            .env("TEMP", &home)
            .env("TMP", &home)
            .creation_flags(0x0800_0000);
        let mut worker = OwnedChild::spawn(command).map_err(io)?;
        tokio::time::timeout(Duration::from_secs(60),async{
            loop{
                if job.cancelled(){return Err(error("Filming cancelled."));}
                tokio::select!{result=worker.wait()=>{if !result.map_err(io)?.success(){let log=std::fs::read_to_string(job.dir.join("worker.log")).unwrap_or_default();return Err(error(format!("Filming failed: {}",log.chars().take(1500).collect::<String>())));}break;},_ = tokio::time::sleep(Duration::from_millis(50))=>{}}
            }
            Ok(())
        }).await.map_err(|_|error("Filming timed out. Check that the local Web build boots and declares the named start."))??;
        job.source.current()?;
        if job.cancelled() {
            return Err(error("Filming cancelled."));
        }
        let mut total = 0;
        for frame in 0..30 {
            let bytes = frame_bytes(job, frame)?;
            total += bytes.len();
            if total > 12 * 1024 * 1024 {
                return Err(error("Film exceeds the 12 MiB frame budget."));
            }
            decode(&bytes)?;
        }
        let meta = std::fs::metadata(job.dir.join("frames.json")).map_err(io)?;
        if meta.len() > 8192 {
            return Err(error("Invalid frame receipt."));
        }
        let frames: Value =
            serde_json::from_slice(&std::fs::read(job.dir.join("frames.json")).map_err(io)?)
                .map_err(io)?;
        let entries = frames
            .as_array()
            .filter(|v| v.len() == 30)
            .ok_or_else(|| error("Incomplete frame receipt."))?;
        let mut times = vec![];
        let mut versions = vec![];
        for (index, item) in entries.iter().enumerate() {
            let bytes = frame_bytes(job, index as u64)?;
            let seconds = item["seconds"]
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 0.0 && *v < 60.0)
                .ok_or_else(|| error("Invalid captured frame timestamp."))?;
            if item["index"] != index
                || item["sha256"] != hash(&bytes)
                || item["size"] != bytes.len()
                || times.last().is_some_and(|last| *last > seconds)
            {
                return Err(error(
                    "Captured frame receipt does not match its pixels/timestamps.",
                ));
            }
            times.push(seconds);
            versions.push(hash(&bytes));
        }
        Ok(
            json!({"state":"ready","frames":30,"fps":10,"settleMs":1200,"times":times,"versions":versions}),
        )
    }
}
fn cache_run_id() -> &'static str {
    static RUN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    RUN.get_or_init(|| uuid::Uuid::new_v4().to_string())
}
fn cleanup_cache(root: &Path) -> Result<()> {
    let meta = match std::fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io(e)),
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(error("The move cache must be a regular directory."));
    }
    // Every manager in this daemon shares a namespace. A package-router reload
    // must never sweep another still-owned process's files from this run.
    for (index, entry) in std::fs::read_dir(root).map_err(io)?.enumerate() {
        if index >= 4096 {
            return Err(error(
                "The move cache needs manual inspection before capture.",
            ));
        }
        let entry = entry.map_err(io)?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if uuid::Uuid::parse_str(&name).is_err() {
            continue;
        }
        let meta = std::fs::symlink_metadata(entry.path()).map_err(io)?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(error(
                "Linked or irregular move cache entries need manual inspection.",
            ));
        }
        if name != cache_run_id() {
            std::fs::remove_dir_all(entry.path()).map_err(io)?;
        }
    }
    Ok(())
}
fn cache_job(jobs: &mut HashMap<String, Arc<Job>>, job: Arc<Job>) -> Result<()> {
    // Refilming replaces that move's old ID rather than consuming another slot.
    jobs.retain(|_, old| {
        old.workspace != job.workspace
            || old.source.root != job.source.root
            || old.source.info["thing"] != job.source.info["thing"]
            || old.start != job.start
    });
    if jobs.len() >= 8 {
        let oldest = jobs
            .iter()
            .filter(|(_, j)| j.status.lock().unwrap()["state"] != "filming")
            .min_by_key(|(_, j)| j.created)
            .map(|(id, _)| id.clone());
        if let Some(oldest) = oldest {
            jobs.remove(&oldest);
        } else {
            return Err(error("The film cache is busy."));
        }
    }
    jobs.insert(job.id.clone(), job);
    Ok(())
}
fn chrome() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let paths = vec![PathBuf::from(
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    )];
    #[cfg(target_os = "windows")]
    let paths: Vec<_> = ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|p| PathBuf::from(p).join("Google/Chrome/Application/chrome.exe"))
        .collect();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let paths = vec![
        PathBuf::from("/usr/bin/google-chrome"),
        PathBuf::from("/usr/bin/chromium"),
        PathBuf::from("/usr/bin/chromium-browser"),
    ];
    paths
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| error("Install Chrome on this machine before filming."))
}
fn frame_bytes(job: &Job, frame: u64) -> Result<Vec<u8>> {
    let path = job.dir.join(format!("frame-{frame:02}.png"));
    let meta = std::fs::symlink_metadata(&path).map_err(io)?;
    if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
        return Err(error("Captured frame is invalid or oversized."));
    }
    let bytes = std::fs::read(path).map_err(io)?;
    let status = job.status.lock().unwrap();
    if status["state"] == "ready" && status["versions"][frame as usize] != hash(&bytes) {
        return Err(error("Cached film pixels changed. Refilm explicitly."));
    }
    Ok(bytes)
}
fn decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_limits(png::Limits {
        bytes: 4 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().map_err(io)?;
    let (w, h) = (reader.info().width, reader.info().height);
    if w == 0
        || h == 0
        || w > 480
        || h > 480
        || reader.info().color_type != png::ColorType::Rgba
        || reader.info().bit_depth != png::BitDepth::Eight
    {
        return Err(error("Captured frames need bounded 8-bit RGBA pixels."));
    }
    let mut data = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or_else(|| error("Invalid PNG allocation."))?
    ];
    reader.next_frame(&mut data).map_err(io)?;
    reader.finish().map_err(io)?;
    Ok((w, h, data))
}
fn png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    let mut data = vec![];
    {
        let mut encoder = png::Encoder::new(&mut data, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(io)?;
        writer.write_image_data(rgba).map_err(io)?;
    }
    Ok(data)
}
fn attachment_dir(workspace: &str) -> Result<PathBuf> {
    let mut root = Path::new(workspace).canonicalize().map_err(io)?;
    for name in [".cadre", "attachments"] {
        root.push(name);
        match std::fs::create_dir(&root) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io(e)),
        };
        let meta = std::fs::symlink_metadata(&root).map_err(io)?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(error(
                "Attachment staging directories must be regular directories.",
            ));
        }
    }
    let ignore = root.join(".gitignore");
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(ignore)
    {
        Ok(mut f) => {
            use std::io::Write;
            f.write_all(b"*\n").map_err(io)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(io(e)),
    };
    let ignore = root.join(".gitignore");
    let meta = std::fs::symlink_metadata(&ignore).map_err(io)?;
    if !meta.is_file()
        || meta.len() > 2
        || !matches!(
            std::fs::read(&ignore).map_err(io)?.as_slice(),
            b"*" | b"*\n"
        )
    {
        return Err(error("Attachment .gitignore must be a regular file containing only *. Review it before staging."));
    }
    Ok(root)
}
fn correction(job: &Job, p: &Value) -> Result<Value> {
    let note = text(p, "note")?;
    if note.trim().is_empty() {
        return Err(error("Describe the correction first."));
    }
    let selected = p["frame"]
        .as_u64()
        .filter(|n| *n < 30)
        .ok_or_else(|| error("Choose a captured frame."))?;
    let frames = if p["strip"] == true {
        let mut f = vec![0, 6, 12, 18, 24, 29];
        if !f.contains(&selected) {
            f[0] = selected;
            f.sort();
        }
        f
    } else {
        vec![selected]
    };
    let mark = if p["mark"].is_null() {
        None
    } else {
        let a = p["mark"]
            .as_array()
            .filter(|v| v.len() == 2)
            .ok_or_else(|| error("Invalid frame mark."))?;
        let mut out = [0.0; 2];
        for i in 0..2 {
            out[i] = a[i]
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0)
                .ok_or_else(|| error("Invalid normalized frame mark."))?;
        }
        Some(out)
    };
    let images = frames
        .iter()
        .map(|f| decode(&frame_bytes(job, *f)?))
        .collect::<Result<Vec<_>>>()?;
    let width = images.iter().map(|i| i.0).max().unwrap();
    let height = images.iter().map(|i| i.1).max().unwrap();
    let cols = if images.len() > 1 { 3 } else { 1 };
    let rows = images.len().div_ceil(cols);
    let out_w = width as usize * cols;
    let out_h = height as usize * rows;
    let mut rgba = vec![24; out_w * out_h * 4];
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    for (index, (w, h, data)) in images.iter().enumerate() {
        let ox = index % cols * width as usize;
        let oy = index / cols * height as usize;
        for y in 0..*h as usize {
            let dest = ((oy + y) * out_w + ox) * 4;
            rgba[dest..dest + *w as usize * 4]
                .copy_from_slice(&data[y * *w as usize * 4..(y + 1) * *w as usize * 4]);
        }
        if frames[index] == selected {
            if let Some([x, y]) = mark {
                let cx = ox + (x * (*w - 1) as f64).round() as usize;
                let cy = oy + (y * (*h - 1) as f64).round() as usize;
                for dy in -8i32..=8 {
                    for dx in -8i32..=8 {
                        if dx.abs() > 1
                            && dy.abs() > 1
                            && !(dx * dx + dy * dy >= 42 && dx * dx + dy * dy <= 70)
                        {
                            continue;
                        }
                        let (px, py) = (cx as i32 + dx, cy as i32 + dy);
                        if px >= ox as i32
                            && py >= oy as i32
                            && px < (ox + *w as usize) as i32
                            && py < (oy + *h as usize) as i32
                        {
                            let at = (py as usize * out_w + px as usize) * 4;
                            rgba[at..at + 4].copy_from_slice(&[255, 65, 75, 255]);
                        }
                    }
                }
            }
        }
    }
    let bytes = png(out_w as u32, out_h as u32, &rgba)?;
    // Rehash current bytes before any attachment write, including same-size edits.
    let current = source::inspect(
        &job.workspace,
        &json!({"game":p["game"],"thing":p["thing"],"expectedGameId":p["expectedGameId"],"web":job.source.web}),
    )?;
    if current.root != job.source.root || current.info["token"] != job.source.info["token"] {
        return Err(error(
            "Game/build changed. Keep your correction note and refilm.",
        ));
    }
    if job.workspace.contains(['\r', '\n']) {
        return Err(error(
            "This workspace cannot carry an attachment path in a prompt.",
        ));
    }
    let dir = attachment_dir(&job.workspace)?;
    let basename = format!("move-{}", uuid::Uuid::new_v4());
    let image = dir.join(format!("{basename}.png"));
    let receipt_path = dir.join(format!("{basename}.json"));
    let timing = job.status.lock().unwrap()["times"].clone();
    let receipt = json!({"gameId":job.source.info["gameId"],"thing":job.source.info["thing"],"start":job.start,"snapshot":job.source.info["token"],"film":job.id,"fps":10,"settleMs":1200,"frames":frames,"selectedFrame":selected,"seconds":timing[selected as usize],"captureTimes":timing,"mark":mark,"unsavedPreviewValues":job.changes,"web":job.source.web,"sha256":hash(&bytes),"note":note});
    let receipt_bytes = serde_json::to_vec_pretty(&receipt).map_err(io)?;
    let receipt_text = serde_json::to_string_pretty(&receipt).map_err(io)?;
    use std::io::Write;
    let mut image_file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&image)
        .map_err(io)?;
    if let Err(err) = image_file.write_all(&bytes) {
        drop(image_file);
        let _ = std::fs::remove_file(&image);
        return Err(io(err));
    }
    drop(image_file);
    let mut receipt_file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&receipt_path)
    {
        Ok(file) => file,
        Err(err) => {
            let _ = std::fs::remove_file(&image);
            return Err(io(err));
        }
    };
    if let Err(err) = receipt_file.write_all(&receipt_bytes) {
        drop(receipt_file);
        let _ = std::fs::remove_file(&receipt_path);
        let _ = std::fs::remove_file(&image);
        return Err(io(err));
    }
    Ok(
        json!({"gameId":job.source.info["gameId"],"text":format!("Review this named move in the existing local Web build. This is a user correction request; preserve unrelated game files. Frames are ordered left-to-right, then top-to-bottom; the red mark belongs to the selected frame. Read the image and receipt below.\n{}\n{}\n{}",image.display(),receipt_path.display(),receipt_text)}),
    )
}
