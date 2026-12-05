//! Local durable evidence; process authority and result leases are deliberately never persisted.
use super::{error, hash, io, snapshot, validate, StudioResult, LIMIT};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
#[cfg(not(windows))]
use std::{fs::File, io::Write};
const OUTPUT_DAYS: u64 = 7 * 86400;
const RECEIPT_DAYS: u64 = 30 * 86400;
const META_LIMIT: usize = 64 * 1024;
const THUMBNAIL_LIMIT: usize = 512 * 1024;
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Receipt {
    schema: u8,
    id: String,
    root: String,
    boot: String,
    status: String,
    created_at: u64,
    source_path: String,
    source_version: String,
    game_id: String,
    options: Value,
    version: String,
    size: usize,
    sha256: String,
    #[serde(default)]
    thumbnail_size: usize,
    #[serde(default)]
    thumbnail_sha256: String,
    report: Value,
    imported_path: Option<String>,
    attempt_id: Option<String>,
}
#[derive(Clone)]
struct PendingBinding {
    intent: String,
    scope: String,
    generation: u64,
    token: String,
}
pub struct Results {
    directory: PathBuf,
    serial: Mutex<()>,
    boot: String,
    leases: Mutex<HashMap<String, (String, u64)>>,
    inflight_imports: Mutex<std::collections::HashSet<String>>,
    pending_bindings: Mutex<HashMap<String, PendingBinding>>,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn identity(id: &str) -> StudioResult<()> {
    if uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id) {
        Ok(())
    } else {
        Err(error("Invalid Blender receipt identity."))
    }
}
pub(super) fn read(path: &Path, limit: usize) -> StudioResult<Vec<u8>> {
    #[cfg(unix)]
    let file = File::from(
        rustix::fs::open(
            path,
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::NONBLOCK
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .map_err(io)?,
    );
    #[cfg(windows)]
    let file = {
        let parent = path
            .parent()
            .ok_or_else(|| error("Invalid Blender custody file path."))?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| error("Invalid Blender custody file name."))?;
        cadre_daemon_support::win_fs::open_private_file(parent, name, false).map_err(io)?
    };
    #[cfg(not(any(unix, windows)))]
    let file = File::open(path).map_err(io)?;
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return Err(error("Invalid or oversized Blender custody file."));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(error("Linked Blender custody files are refused."));
        }
    }
    #[cfg(windows)]
    {
        let id = cadre_daemon_support::win_fs::handle_identity(&file).map_err(io)?;
        if id.is_reparse_point || id.is_dir || id.links != 1 {
            return Err(error("Linked Blender custody files are refused."));
        }
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() > limit {
        return Err(error("Blender custody file grew beyond its limit."));
    }
    Ok(bytes)
}
pub(super) fn write(directory: &Path, path: &Path, bytes: &[u8]) -> StudioResult<()> {
    #[cfg(windows)]
    {
        let name = path
            .file_name()
            .ok_or_else(|| error("Invalid Blender custody file name."))?;
        cadre_daemon_support::win_fs::write_atomic(directory, Path::new(name), bytes, true)
            .map_err(io)
    }
    #[cfg(not(windows))]
    {
        let mut temporary = tempfile::Builder::new()
            .prefix(&format!(".pending-{}", uuid::Uuid::new_v4()))
            .suffix(".tmp")
            .rand_bytes(0)
            .tempfile_in(directory)
            .map_err(io)?;
        temporary.write_all(bytes).map_err(io)?;
        temporary.as_file().sync_all().map_err(io)?;
        temporary.persist(path).map_err(io)?;
        #[cfg(unix)]
        File::open(directory).map_err(io)?.sync_all().map_err(io)?;
        Ok(())
    }
}
pub(super) fn private_directory(directory: &Path) -> StudioResult<PathBuf> {
    // The state directory is the daemon's trusted owner-only base. Refuse a substituted
    // receipt child; never derive storage from a workspace or frame-supplied path.
    std::fs::create_dir_all(directory.parent().unwrap()).map_err(io)?;
    if !directory.try_exists().map_err(io)? {
        let builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        builder.create(directory).map_err(io)?;
        #[cfg(unix)]
        File::open(directory.parent().unwrap())
            .map_err(io)?
            .sync_all()
            .map_err(io)?;
    }
    let meta = std::fs::symlink_metadata(directory).map_err(io)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(error("Blender receipt storage is not a private directory."));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.uid() != rustix::process::geteuid().as_raw()
            || meta.permissions().mode() & 0o077 != 0
        {
            return Err(error("Blender receipt storage must be owner-only."));
        }
    }
    #[cfg(windows)]
    {
        let id = cadre_daemon_support::win_fs::physical_identity(directory)
            .map_err(|_| error("Blender receipt storage is not a private directory."))?;
        if !id.is_dir {
            return Err(error("Blender receipt storage is not a private directory."));
        }
    }
    directory.canonicalize().map_err(io)
}
impl Results {
    pub fn new(state: PathBuf) -> Self {
        Self {
            directory: state.join("blender-receipts"),
            serial: Mutex::new(()),
            boot: uuid::Uuid::new_v4().to_string(),
            leases: Mutex::new(HashMap::new()),
            inflight_imports: Mutex::new(std::collections::HashSet::new()),
            pending_bindings: Mutex::new(HashMap::new()),
        }
    }
    pub fn clear(&self) {
        let _guard = self.serial.lock().unwrap();
        self.leases.lock().unwrap().clear();
    }
    fn directory(&self) -> StudioResult<PathBuf> {
        private_directory(&self.directory)
    }
    fn path(directory: &Path, id: &str, extension: &str) -> StudioResult<PathBuf> {
        identity(id)?;
        Ok(directory.join(format!("{id}.{extension}")))
    }
    fn receipt(directory: &Path, id: &str) -> StudioResult<Receipt> {
        let r: Receipt = serde_json::from_slice(&read(
            &Self::path(directory, id, "json")?,
            META_LIMIT,
        )?)
        .map_err(|_| {
            error("Blender receipt metadata is damaged; no execution or import was attempted.")
        })?;
        if r.schema != 1
            || r.id != id
            || r.created_at > now().saturating_add(60)
            || r.source_path.len() > 4096
            || r.game_id.len() > 160
            || r.version.len() > 256
            || !matches!(
                r.status.as_str(),
                "running"
                    | "ready"
                    | "failed"
                    | "discarded"
                    | "imported"
                    | "importing"
                    | "uncertain"
            )
            || r.size > LIMIT
            || r.root.len() > 256
            || uuid::Uuid::parse_str(&r.boot).is_err()
            || r.source_version.len() != 64
            || !r.source_version.bytes().all(|b| b.is_ascii_hexdigit())
            || super::options(&r.options).is_err()
            || (matches!(
                r.status.as_str(),
                "ready" | "importing" | "imported" | "uncertain"
            ) && (r.size == 0
                || r.sha256.len() != 64
                || !r.sha256.bytes().all(|b| b.is_ascii_hexdigit())))
            || (r.status == "importing"
                && r.attempt_id
                    .as_deref()
                    .is_none_or(|id| identity(id).is_err()))
        {
            return Err(error(
                "Blender receipt metadata is damaged; no execution or import was attempted.",
            ));
        }
        Ok(r)
    }
    fn save(directory: &Path, r: &Receipt) -> StudioResult<()> {
        let bytes = serde_json::to_vec(r).map_err(io)?;
        if bytes.len() > META_LIMIT {
            return Err(error("Blender receipt metadata exceeds its limit."));
        }
        write(directory, &Self::path(directory, &r.id, "json")?, &bytes)
    }
    fn remove_output(directory: &Path, id: &str) -> StudioResult<()> {
        match std::fs::remove_file(Self::path(directory, id, "glb")?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io(e)),
        }?;
        match std::fs::remove_file(Self::path(directory, id, "png")?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io(e)),
        }
    }
    fn records(&self, directory: &Path) -> StudioResult<Vec<Receipt>> {
        let mut records = Vec::new();
        for (index, entry) in std::fs::read_dir(directory).map_err(io)?.enumerate() {
            if index >= 200 {
                return Err(error(
                    "Blender receipt storage exceeds its entry limit. Inspect private custody before continuing.",
                ));
            }
            let entry = entry.map_err(io)?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(id) = name
                .strip_prefix(".pending-")
                .and_then(|n| n.strip_suffix(".tmp"))
            {
                identity(id)?;
                read(&entry.path(), LIMIT)?;
                std::fs::remove_file(entry.path()).map_err(io)?;
            } else if let Some(id) = name.strip_suffix(".json") {
                records.push(Self::receipt(directory, id)?);
            } else if let Some(id) = name.strip_suffix(".glb") {
                identity(id)?;
            } else if let Some(id) = name.strip_suffix(".png") {
                identity(id)?;
            } else {
                return Err(error(
                    "Unknown Blender custody file; inspect private storage before continuing.",
                ));
            }
        }
        Ok(records)
    }
    fn binding_active(&self, r: &Receipt) -> bool {
        self.pending_bindings.lock().unwrap().contains_key(&r.id)
            || (r.report["putBack"]["boot"] == self.boot
                && r.report["putBack"]["phase"] == "active")
    }
    fn maintain(&self, directory: &Path, records: &mut Vec<Receipt>) -> StudioResult<()> {
        let timestamp = now();
        for r in records.iter() {
            if self.binding_active(r)
                || self.inflight_imports.lock().unwrap().contains(&r.id)
                || (r.status == "running" && r.boot == self.boot)
            {
                continue;
            }
            if timestamp.saturating_sub(r.created_at) >= OUTPUT_DAYS
                || matches!(r.status.as_str(), "discarded" | "imported" | "failed")
            {
                Self::remove_output(directory, &r.id)?;
            }
            if timestamp.saturating_sub(r.created_at) >= RECEIPT_DAYS {
                std::fs::remove_file(Self::path(directory, &r.id, "json")?).map_err(io)?;
                self.leases.lock().unwrap().remove(&r.id);
            }
        }
        records.retain(|r| {
            timestamp.saturating_sub(r.created_at) < RECEIPT_DAYS
                || self.binding_active(r)
                || self.inflight_imports.lock().unwrap().contains(&r.id)
                || (r.status == "running" && r.boot == self.boot)
        });
        #[cfg(unix)]
        File::open(directory).map_err(io)?.sync_all().map_err(io)?;
        Ok(())
    }
    pub fn admit(&self) -> StudioResult<()> {
        let _guard = self.serial.lock().unwrap();
        self.admit_inner()
    }
    fn admit_inner(&self) -> StudioResult<()> {
        let directory = self.directory()?;
        let mut records = self.records(&directory)?;
        self.maintain(&directory, &mut records)?;
        if records.len() >= 64 {
            return Err(error(
                "Blender history is full (64 receipts). Explicitly forget old receipts before running again.",
            ));
        }
        let mut files = 0;
        for entry in std::fs::read_dir(&directory).map_err(io)? {
            let entry = entry.map_err(io)?;
            if entry.path().extension().is_some_and(|ext| ext == "glb") {
                files += 1;
            }
        }
        let running = records
            .iter()
            .filter(|r| r.status == "running" && r.boot == self.boot)
            .count();
        if files + running >= 8 {
            return Err(error(
                "Import or discard retained Blender outputs first (eight-output / 32 MiB limit).",
            ));
        }
        Ok(())
    }
    pub fn begin(
        &self,
        root: String,
        params: &Value,
        source_version: String,
        options: Value,
        version: String,
    ) -> StudioResult<String> {
        let _guard = self.serial.lock().unwrap();
        self.admit_inner()?;
        if version.len() > 256 {
            return Err(error("Blender version text exceeds the receipt limit."));
        }
        let source_path = params["path"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .ok_or_else(|| error("Missing Blender source path."))?
            .to_owned();
        let game_id = params["expectedGameId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 160)
            .ok_or_else(|| error("Missing Blender game identity."))?
            .to_owned();
        let id = uuid::Uuid::new_v4().to_string();
        let receipt = Receipt {
            schema: 1,
            id: id.clone(),
            root,
            boot: self.boot.clone(),
            status: "running".into(),
            created_at: now(),
            source_path,
            source_version,
            game_id,
            options,
            version,
            size: 0,
            sha256: String::new(),
            thumbnail_size: 0,
            thumbnail_sha256: String::new(),
            report: Value::Null,
            imported_path: None,
            attempt_id: None,
        };
        Self::save(&self.directory()?, &receipt)?;
        Ok(id)
    }
    pub fn pin_save_review(&self, id: &str, report: Value) -> StudioResult<()> {
        let _guard = self.serial.lock().unwrap();
        let directory = self.directory()?;
        let mut r = Self::receipt(&directory, id)?;
        if r.status != "running" || r.boot != self.boot {
            return Err(error("This Blender execution is no longer current."));
        }
        r.report = report;
        Self::save(&directory, &r)
    }
    pub fn fail(&self, id: &str) -> StudioResult<()> {
        let _guard = self.serial.lock().unwrap();
        let directory = self.directory()?;
        let mut receipt = Self::receipt(&directory, id)?;
        // A later acknowledgement failure must never destroy an already published result.
        if receipt.status != "running" || receipt.boot != self.boot {
            return Ok(());
        }
        receipt.status = "failed".into();
        Self::save(&directory, &receipt)?;
        Self::remove_output(&directory, id)
    }
    pub fn finish(
        &self,
        id: &str,
        scope: String,
        generation: u64,
        bytes: Vec<u8>,
        thumbnail: Option<Vec<u8>>,
        report: Value,
    ) -> StudioResult<Value> {
        let _guard = self.serial.lock().unwrap();
        if bytes.is_empty() || bytes.len() > LIMIT {
            return Err(error("The Blender result exceeds its file limit."));
        }
        validate(&bytes)?;
        if let Some(thumbnail) = &thumbnail {
            if thumbnail.len() < 24
                || thumbnail.len() > THUMBNAIL_LIMIT
                || &thumbnail[..8] != b"\x89PNG\r\n\x1a\n"
            {
                return Err(error("The Blender thumbnail is invalid or oversized."));
            }
        }
        let directory = self.directory()?;
        let mut r = Self::receipt(&directory, id)?;
        if r.status != "running" || r.boot != self.boot {
            return Err(error("This Blender execution is no longer current."));
        }
        r.size = bytes.len();
        r.sha256 = hash(&bytes);
        r.thumbnail_size = thumbnail.as_ref().map_or(0, Vec::len);
        r.thumbnail_sha256 = thumbnail.as_ref().map_or_else(String::new, |v| hash(v));
        r.report = report;
        r.status = "ready".into();
        // Check metadata bounds before creating a payload, then publish payload before receipt.
        if serde_json::to_vec(&r).map_err(io)?.len() > META_LIMIT {
            return Err(error("Blender report exceeds the receipt limit."));
        }
        write(&directory, &Self::path(&directory, id, "glb")?, &bytes)?;
        if let Some(thumbnail) = thumbnail {
            write(&directory, &Self::path(&directory, id, "png")?, &thumbnail)?;
        }
        Self::save(&directory, &r)?;
        self.leases
            .lock()
            .unwrap()
            .insert(id.into(), (scope, generation));
        Ok(Self::view(&r, "ready"))
    }
    fn bytes(directory: &Path, r: &Receipt) -> StudioResult<Vec<u8>> {
        let bytes = read(&Self::path(directory, &r.id, "glb")?, LIMIT)?;
        if bytes.is_empty() || bytes.len() != r.size || hash(&bytes) != r.sha256 {
            return Err(error(
                "Blender result was modified; restore/import refused.",
            ));
        }
        validate(&bytes)?;
        Ok(bytes)
    }
    fn thumbnail_bytes(directory: &Path, r: &Receipt) -> StudioResult<Vec<u8>> {
        let bytes = read(&Self::path(directory, &r.id, "png")?, THUMBNAIL_LIMIT)?;
        if bytes.len() != r.thumbnail_size
            || hash(&bytes) != r.thumbnail_sha256
            || bytes.len() < 24
            || &bytes[..8] != b"\x89PNG\r\n\x1a\n"
            || &bytes[12..16] != b"IHDR"
            || u32::from_be_bytes(bytes[16..20].try_into().unwrap()) > 512
            || u32::from_be_bytes(bytes[20..24].try_into().unwrap()) > 512
        {
            return Err(error("Blender thumbnail was modified or is missing."));
        }
        Ok(bytes)
    }
    fn status(&self, directory: &Path, r: &Receipt, root: &Path) -> &'static str {
        if r.status == "importing" {
            return if r.boot == self.boot {
                "importing"
            } else {
                "import-uncertain"
            };
        }
        if r.status == "uncertain" {
            return "import-uncertain";
        }
        match r.status.as_str() {
            "discarded" => return "discarded",
            "imported" => return "imported",
            "failed" => return "failed",
            "running" => {
                return if r.boot == self.boot {
                    "running"
                } else {
                    "interrupted"
                };
            }
            _ => {}
        }
        if now().saturating_sub(r.created_at) >= OUTPUT_DAYS {
            return "expired";
        }
        let Ok(path) = Self::path(directory, &r.id, "glb") else {
            return "tampered";
        };
        if std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return "missing";
        }
        if Self::bytes(directory, r).is_err() {
            return "tampered";
        }
        match snapshot(root, &r.source_path) {
            Ok(source) if hash(&source) == r.source_version => "ready",
            _ => "stale",
        }
    }
    fn view(r: &Receipt, status: &str) -> Value {
        json!({"id":r.id,"status":status,"createdAt":r.created_at,"expiresAt":r.created_at.saturating_add(OUTPUT_DAYS),"receiptExpiresAt":r.created_at.saturating_add(RECEIPT_DAYS),"sourcePath":r.source_path,"sourceVersion":r.source_version,"gameId":r.game_id,"options":r.options,"version":r.version,"size":r.size,"sha256":r.sha256,"thumbnailSize":r.thumbnail_size,"thumbnailSha256":r.thumbnail_sha256,"report":r.report,"importedPath":r.imported_path,"attemptId":r.attempt_id})
    }
    fn inspection_view(&self, directory: &Path, r: &Receipt, root: &Path) -> Value {
        let mut view = Self::view(r, self.status(directory, r, root));
        view["bindingActive"] = json!(self.binding_active(r));
        if let Some(path) = &r.imported_path {
            view["importedIntegrity"] = json!(match snapshot(root, path) {
                Ok(bytes) if hash(&bytes) == r.sha256 => "verified",
                Ok(_) => "modified",
                Err(_) => "missing-or-unreadable",
            });
        }
        view["inspection"] = json!(hash(&serde_json::to_vec(&view).unwrap()));
        view
    }
    fn storage(&self, directory: &Path, root_key: &str) -> StudioResult<Value> {
        let mut entries = Vec::new();
        let mut metadata = std::collections::HashSet::new();
        let mut outputs = Vec::new();
        for (index, entry) in std::fs::read_dir(directory).map_err(io)?.enumerate() {
            if index >= 200 {
                return Err(error(
                    "Private Blender storage exceeds its directory-entry limit. Inspect the owner-only custody directory.",
                ));
            }
            let entry = entry.map_err(io)?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(id) = name.strip_suffix(".json") {
                identity(id)?;
                metadata.insert(id.to_owned());
                match Self::receipt(directory, id) {
                    Ok(r) if r.root != root_key => {
                        let status = match r.status.as_str() {
                            "running" | "importing" if r.boot == self.boot => r.status.as_str(),
                            "running" => "interrupted",
                            "ready" | "importing" | "uncertain" => "retained-unverified",
                            status => status,
                        };
                        entries.push(json!({"id":id,"createdAt":r.created_at,"status":status}));
                    }
                    Ok(_) => {}
                    Err(_) => {
                        entries.push(json!({"id":id,"createdAt":0,"status":"damaged-metadata"}))
                    }
                }
            } else if let Some(id) = name.strip_suffix(".glb") {
                identity(id)?;
                outputs.push(id.to_owned());
            } else if let Some(id) = name.strip_suffix(".png") {
                identity(id)?;
            } else if let Some(id) = name
                .strip_prefix(".pending-")
                .and_then(|n| n.strip_suffix(".tmp"))
            {
                identity(id)?;
            } else {
                return Err(error(
                    "Unknown private Blender file; inspect the owner-only custody directory before continuing.",
                ));
            }
        }
        for id in &outputs {
            if !metadata.contains(id) {
                entries.push(json!({"id":id,"createdAt":0,"status":"orphan-output"}));
            }
        }
        Ok(
            json!({"receipts":entries,"totalReceipts":metadata.len(),"totalOutputs":outputs.len(),"receiptLimit":64,"outputLimit":8}),
        )
    }
    /// Read only fixed project metadata paths beneath a pinned, no-follow root.
    #[cfg(unix)]
    fn project_metadata(root: &Path, parts: &[&str], limit: usize) -> StudioResult<Vec<u8>> {
        use rustix::fs::{open, openat, Mode, OFlags};
        use std::os::unix::fs::MetadataExt;
        let expected = std::fs::metadata(root).map_err(io)?;
        let mut directory = open(
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io)?;
        let opened = rustix::fs::fstat(&directory).map_err(io)?;
        if opened.st_dev as u64 != expected.dev() || opened.st_ino != expected.ino() {
            return Err(error("The workspace root changed."));
        }
        for part in &parts[..parts.len() - 1] {
            directory = openat(
                &directory,
                *part,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io)?;
        }
        let file = File::from(
            openat(
                &directory,
                parts[parts.len() - 1],
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io)?,
        );
        let metadata = file.metadata().map_err(io)?;
        if !metadata.is_file() || metadata.len() > limit as u64 || metadata.nlink() != 1 {
            return Err(error("Project binding evidence is invalid or oversized."));
        }
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        if bytes.len() > limit {
            return Err(error("Project binding evidence grew beyond its limit."));
        }
        Ok(bytes)
    }
    #[cfg(windows)]
    fn project_metadata(root: &Path, parts: &[&str], limit: usize) -> StudioResult<Vec<u8>> {
        let mut rel = PathBuf::new();
        for part in parts {
            rel.push(part);
        }
        let target = root.join(&rel);
        let id = cadre_daemon_support::win_fs::physical_identity(&target)
            .map_err(|_| error("Project binding evidence is invalid or oversized."))?;
        if id.is_dir || id.links != 1 || id.size > limit as u64 {
            return Err(error("Project binding evidence is invalid or oversized."));
        }
        cadre_daemon_support::win_fs::read_bounded(root, &rel, limit as u64).map_err(io)
    }
    #[cfg(not(any(unix, windows)))]
    fn project_metadata(_: &Path, _: &[&str], _: usize) -> StudioResult<Vec<u8>> {
        Err(error(
            "Fixed Blender tools currently require macOS or Windows.",
        ))
    }
    /// Reconcile native evidence, never a caller-supplied success flag. A prepared, absent,
    /// ambiguous or unreadable journal remains uncertain and never triggers a replay.
    fn binding_outcome(r: &Receipt, root: &Path) -> Value {
        let evidence = (|| -> StudioResult<Value> {
            let manifest = Self::project_metadata(root, &[".cadre-game.json"], 256 * 1024)?;
            let game: Value = serde_json::from_slice(&manifest).map_err(io)?;
            if game["id"].as_str() != Some(r.game_id.as_str()) {
                return Err(error("The game identity changed."));
            }
            let journal = Self::project_metadata(
                root,
                &[".cadre", "model-action-versions.json"],
                256 * 1024,
            )?;
            let history: Value = serde_json::from_slice(&journal).map_err(io)?;
            let entries = history["entries"]
                .as_array()
                .filter(|entries| entries.len() <= 64 && history["version"] == 1)
                .ok_or_else(|| error("The game model history needs inspection."))?;
            let editor = &r.report["editor"];
            let matching: Vec<_> = entries
                .iter()
                .filter(|entry| {
                    entry["operation"] == "blender-edit"
                        && entry["blenderResultId"] == r.id
                        && entry["blenderIntentId"] == r.report["putBack"]["id"]
                        && entry["thing"] == editor["thing"]
                        && entry["originalPath"] == editor["sourcePath"]
                        && entry["beforeVersion"] == editor["sourceVersion"]
                        && entry["source"].as_str() == r.imported_path.as_deref()
                        && entry["sourceVersion"].as_str() == Some(r.sha256.as_str())
                        && entry["afterVersion"].as_str() == Some(r.sha256.as_str())
                        && entry["after"] == format!("assets/imported/models/{}.glb", r.sha256)
                })
                .collect();
            if matching.len() != 1 {
                return Err(error("No unique matching game binding receipt. Binding may have committed; inspect game history."));
            }
            let entry = matching[0];
            identity(entry["id"].as_str().unwrap_or(""))?;
            let status = entry["status"]
                .as_str()
                .filter(|status| matches!(*status, "prepared" | "applied" | "rolled-back"))
                .ok_or_else(|| error("The matching game binding receipt needs inspection."))?;
            if hash(&snapshot(root, entry["after"].as_str().unwrap_or(""))?) != r.sha256 {
                return Err(error(
                    "The retained game binding output changed or is missing.",
                ));
            }
            Ok(
                json!({"status":status,"historyId":entry["id"],"path":entry["after"],"journalSha256":hash(&journal),"gameManifestSha256":hash(&manifest),"evidence":"game-model-history","notice":"This records the retained game-history outcome, not the current thing binding. Prepared outcomes remain uncertain. Inspect game history before any retry."}),
            )
        })();
        evidence.unwrap_or_else(|e| json!({"status":"uncertain","notice":e.message}))
    }
    fn reconcile_binding(directory: &Path, r: &mut Receipt, root: &Path) -> StudioResult<()> {
        if r.report.get("putBack").is_none() || r.status != "imported" {
            return Ok(());
        }
        let outcome = Self::binding_outcome(r, root);
        if r.report["bindingOutcome"] != outcome {
            r.report["bindingOutcome"] = outcome;
            Self::save(directory, r)?;
        }
        Ok(())
    }
    /// Serialize closure with import transitions. Publishing the result tombstone first is
    /// crash safe: a failed editor write leaves a pinned event that explicit closure can retry.
    pub fn close_save_review(
        &self,
        root_key: &str,
        session: Option<&str>,
        root: &Path,
        params: &Value,
        close: impl FnOnce(&str) -> StudioResult<Value>,
    ) -> StudioResult<Value> {
        let _guard = self.serial.lock().unwrap();
        let directory = self.directory()?;
        let id = params["resultId"]
            .as_str()
            .ok_or_else(|| error("Missing result identity."))?;
        let path = Self::path(&directory, id, "json")?;
        if self.inflight_imports.lock().unwrap().contains(id)
            || self.pending_bindings.lock().unwrap().contains_key(id)
        {
            return Err(error("Wait for the active import/binding before closing its review, even if metadata is missing."));
        }
        let missing = match std::fs::symlink_metadata(&path) {
            Ok(_) => false,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(e) => return Err(io(e)),
        };
        if missing {
            if params["expectedResultStatus"] != "missing-receipt"
                || params["expectedInspection"] != "missing-receipt"
            {
                return Err(error(
                    "Inspect the missing receipt explicitly before closing.",
                ));
            }
            return close("missing-receipt");
        }
        let mut r = Self::receipt(&directory, id)?;
        if r.root != root_key
            || params["expectedGameId"].as_str() != Some(r.game_id.as_str())
            || r.report["exportChatId"].as_str() != session
            || r.report["saveEventId"] != params["saveId"]
            || r.report["editor"]["id"] != params["id"]
        {
            return Err(error(
                "Inspect the exact original chat save/export receipt.",
            ));
        }
        Self::reconcile_binding(&directory, &mut r, root)?;
        let inspected = self.inspection_view(&directory, &r, root);
        let status = inspected["status"].as_str().unwrap();
        if matches!(status, "running" | "importing")
            || self.binding_active(&r)
            || self.inflight_imports.lock().unwrap().contains(id)
        {
            return Err(error(
                "Wait for the active export/import before closing its review.",
            ));
        }
        if params["expectedResultStatus"] != status
            || params["expectedInspection"] != inspected["inspection"]
        {
            return Err(error(
                "The receipt changed. Inspect its current outcome before closing.",
            ));
        }
        if r.report.get("reviewClosure").is_none() {
            r.report["reviewClosure"] = json!({"status":status,"at":now()});
            Self::save(&directory, &r)?;
        }
        self.leases.lock().unwrap().remove(id);
        close(status)
    }
    /// Save-card exports keep their original authenticated chat through restore and import.
    /// Owner cleanup and metadata inspection remain available from the workspace recovery UI.
    pub fn authorize_save_result(
        &self,
        root: &str,
        session: Option<&str>,
        params: &Value,
    ) -> StudioResult<()> {
        let id = params["id"]
            .as_str()
            .ok_or_else(|| error("Missing result identity."))?;
        let r = Self::receipt(&self.directory()?, id)?;
        if r.root != root
            || (r.report.get("exportChatId").is_some()
                && r.report["exportChatId"].as_str() != session)
        {
            return Err(error("This save export belongs to its original game/workspace/chat. Open that exact chat to restore or import it."));
        }
        Ok(())
    }
    pub fn call(
        &self,
        root_key: &str,
        scope: &str,
        generation: u64,
        method: &str,
        params: &Value,
        root: &Path,
    ) -> StudioResult<Value> {
        let _guard = self.serial.lock().unwrap();
        let directory = self.directory()?;
        // Recovery never requires every receipt to parse successfully. This narrow owner-only
        // view exposes only UUID identities and state, never damaged metadata or result bytes.
        if method == "blender.storage" {
            return self.storage(&directory, root_key);
        }
        if method == "blender.forgetStored" {
            let id = params["id"]
                .as_str()
                .ok_or_else(|| error("Missing receipt identity."))?;
            identity(id)?;
            if self.inflight_imports.lock().unwrap().contains(id)
                || self.pending_bindings.lock().unwrap().contains_key(id)
            {
                return Err(error(
                    "Wait for the in-progress import before cleaning its evidence.",
                ));
            }
            if let Ok(r) = Self::receipt(&directory, id) {
                if r.root == root_key {
                    return Err(error(
                        "Use the current workspace's reviewed history cleanup.",
                    ));
                }
                if self.binding_active(&r)
                    || (matches!(r.status.as_str(), "running" | "importing") && r.boot == self.boot)
                {
                    return Err(error(
                        "Wait for the in-progress Blender job/import before cleaning its evidence.",
                    ));
                }
            }
            Self::remove_output(&directory, id)?;
            match std::fs::remove_file(Self::path(&directory, id, "json")?) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(io(e)),
            }
            self.leases.lock().unwrap().remove(id);
            #[cfg(unix)]
            File::open(&directory).map_err(io)?.sync_all().map_err(io)?;
            return Ok(json!({"forgotten":true}));
        }
        let mut records = self.records(&directory)?;
        self.maintain(&directory, &mut records)?;
        if method == "blender.history" {
            let mut views = Vec::new();
            for r in records.iter_mut().filter(|r| r.root == root_key) {
                Self::reconcile_binding(&directory, r, root)?;
                let view = self.inspection_view(&directory, r, root);
                views.push(view);
            }
            views.sort_by(|a, b| b["createdAt"].as_u64().cmp(&a["createdAt"].as_u64()));
            return Ok(
                json!({"receipts":views,"notice":"A lost import acknowledgement may leave an asset already imported. Inspect existing assets before importing a restored result. Nothing is replayed automatically."}),
            );
        }
        let id = params["id"]
            .as_str()
            .ok_or_else(|| error("Missing result identity."))?;
        identity(id)?;
        let mut r = Self::receipt(&directory, id)?;
        if r.root != root_key {
            return Err(error(
                "This Blender receipt belongs to a different workspace.",
            ));
        }
        if r.report.get("reviewClosure").is_some()
            && matches!(
                method,
                "blender.restore" | "blender.page" | "blender.importing" | "blender.bindIntent"
            )
        {
            return Err(error(
                "This save review is closed. Its retained result cannot start another import.",
            ));
        }
        if matches!(
            method,
            "blender.restore" | "blender.forget" | "blender.discard"
        ) && (self.binding_active(&r) || self.inflight_imports.lock().unwrap().contains(id))
        {
            return Err(error(
                "Wait for the in-progress import before changing its evidence.",
            ));
        }
        if method == "blender.forget" {
            if self.binding_active(&r)
                || (matches!(r.status.as_str(), "running" | "importing") && r.boot == self.boot)
            {
                return Err(error(
                    "Cancel and wait for the Blender job before forgetting its receipt.",
                ));
            }
            // Remove the payload first: a failed cleanup must keep discoverable evidence.
            Self::remove_output(&directory, id)?;
            std::fs::remove_file(Self::path(&directory, id, "json")?).map_err(io)?;
            self.leases.lock().unwrap().remove(id);
            #[cfg(unix)]
            File::open(&directory).map_err(io)?.sync_all().map_err(io)?;
            return Ok(json!({"forgotten":true}));
        }
        if method == "blender.restore" {
            if params["expectedGameId"].as_str() != Some(r.game_id.as_str()) {
                return Err(error(
                    "The retained Blender result belongs to a different game.",
                ));
            }
            if r.status == "importing" && r.boot == self.boot {
                return Err(error(
                    "An import is still in progress. Wait for its receipt; if the host was lost, restart the daemon to mark it uncertain.",
                ));
            }
            let uncertain = r.status == "uncertain" || r.status == "importing";
            if uncertain && params["reconcileUncertain"].as_bool() != Some(true) {
                return Err(error(
                    "An import may already have committed. Inspect existing assets, then explicitly reconcile the uncertain receipt before another import.",
                ));
            }
            let mut candidate = r.clone();
            if uncertain {
                candidate.status = "ready".into();
            }
            let status = self.status(&directory, &candidate, root);
            if status != "ready" {
                return Err(error(format!(
                    "Blender result is {status}; restore/import refused. No job was rerun."
                )));
            }
            if uncertain {
                r.status = "ready".into();
                Self::save(&directory, &r)?;
            }
            self.leases
                .lock()
                .unwrap()
                .insert(id.into(), (scope.into(), generation));
            return Ok(Self::view(&r, "ready"));
        }
        if method == "blender.bindingEnded" {
            let pending = self
                .pending_bindings
                .lock()
                .unwrap()
                .get(id)
                .cloned()
                .ok_or_else(|| {
                    error("The originating host binding attempt is no longer current.")
                })?;
            if pending.scope != scope
                || pending.generation != generation
                || params["settlementToken"].as_str() != Some(pending.token.as_str())
                || params["intentId"].as_str() != Some(pending.intent.as_str())
            {
                return Err(error(
                    "Only the original authenticated host attempt can acknowledge this binding.",
                ));
            }
            if !self.binding_active(&r) || r.report["putBack"]["id"] != params["intentId"] {
                return Err(error("This Blender binding intent is no longer current."));
            }
            r.report["putBack"]["phase"] = json!("ended");
            r.report["putBack"]["endedAt"] = json!(now());
            Self::reconcile_binding(&directory, &mut r, root)?;
            Self::save(&directory, &r)?;
            self.pending_bindings.lock().unwrap().remove(id);
            return Ok(json!({"ended":true}));
        }
        if !self
            .leases
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|lease| lease.0 == scope && lease.1 == generation)
        {
            return Err(error(
                "Restore this retained result explicitly in the current workspace/tab before using it.",
            ));
        }
        if method == "blender.discard" {
            if r.status == "importing" && r.boot == self.boot {
                return Err(error(
                    "Wait for the in-progress import before discarding its evidence.",
                ));
            }
            r.status = "discarded".into();
            Self::save(&directory, &r)?;
            Self::remove_output(&directory, id)?;
            self.leases.lock().unwrap().remove(id);
            return Ok(json!({"discarded":true}));
        }
        if method == "blender.importEnded" {
            if r.status != "importing" || params["attemptId"].as_str() != r.attempt_id.as_deref() {
                return Err(error("This Blender import attempt is no longer current."));
            }
            r.status = "uncertain".into();
            Self::save(&directory, &r)?;
            self.inflight_imports.lock().unwrap().remove(id);
            return Ok(json!({"uncertain":true}));
        }
        if method == "blender.imported" {
            let path = params["path"]
                .as_str()
                .ok_or_else(|| error("Missing imported asset path."))?;
            if r.status != "importing"
                || params["attemptId"].as_str() != r.attempt_id.as_deref()
                || params["expectedGameId"].as_str() != Some(r.game_id.as_str())
                || params["version"].as_str() != Some(r.sha256.as_str())
                || hash(&snapshot(root, path)?) != r.sha256
            {
                return Err(error(
                    "The imported asset/attempt does not match the reviewed Blender result.",
                ));
            }
            r.imported_path = Some(path.into());
            r.status = "imported".into();
            Self::save(&directory, &r)?;
            self.inflight_imports.lock().unwrap().remove(id);
            Self::remove_output(&directory, id)?;
            self.leases.lock().unwrap().remove(id);
            return Ok(Self::view(&r, "imported"));
        }
        if self.status(&directory, &r, root) != "ready" {
            return Err(error(
                "Blender result is stale, missing, modified, expired or import-uncertain; refresh retained history.",
            ));
        }
        let bytes = Self::bytes(&directory, &r)?;
        if method == "blender.thumbnail" {
            let thumbnail = Self::thumbnail_bytes(&directory, &r)?;
            let offset = params["offset"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n < thumbnail.len() && n.is_multiple_of(24576))
                .ok_or_else(|| error("Invalid thumbnail offset."))?;
            let end = (offset + 24576).min(thumbnail.len());
            return Ok(
                json!({"offset":offset,"size":thumbnail.len(),"sha256":hash(&thumbnail),"base64":base64::engine::general_purpose::STANDARD.encode(&thumbnail[offset..end]),"next":if end<thumbnail.len(){Some(end)}else{None}}),
            );
        }
        if method == "blender.bindIntent" {
            if self.binding_active(&r) {
                return Err(error("The previous binding may still be active. Wait for its acknowledgement, or restart and inspect recovery."));
            }
            if r.options["operation"] != "editor-export"
                || params["expectedGameId"].as_str() != Some(r.game_id.as_str())
            {
                return Err(error("Choose a saved-editor export for this game."));
            }
            let editor = &r.report["editor"];
            let review = json!({"thing":editor["thing"],"sourcePath":editor["sourcePath"],"sourceVersion":editor["sourceVersion"],"savedVersion":editor["savedVersion"],"resultSha256":r.sha256});
            if params["review"] != review
                || !(params["expectedThingsVersion"].is_null()
                    || params["expectedThingsVersion"]
                        .as_str()
                        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())))
            {
                return Err(error(
                    "The confirmed Blender source, save, export or catalogue changed.",
                ));
            }
            let intent = uuid::Uuid::new_v4().to_string();
            r.report["putBack"] = json!({"id":intent,"boot":self.boot,"phase":"active","review":review,"expectedThingsVersion":params["expectedThingsVersion"],"createdAt":now(),"recovery":"Inspect importedPath and the game model prepared/applied history before any retry; binding may have committed."});
            Self::save(&directory, &r)?;
            let token = uuid::Uuid::new_v4().to_string();
            self.pending_bindings.lock().unwrap().insert(
                id.into(),
                PendingBinding {
                    intent: intent.clone(),
                    scope: scope.into(),
                    generation,
                    token: token.clone(),
                },
            );
            return Ok(json!({"id":intent,"settlementToken":token}));
        }
        if method == "blender.importing" {
            if params["expectedGameId"].as_str() != Some(r.game_id.as_str()) {
                return Err(error("The reviewed result belongs to a different game."));
            }
            r.status = "importing".into();
            r.boot = self.boot.clone();
            r.attempt_id = Some(uuid::Uuid::new_v4().to_string());
            Self::save(&directory, &r)?;
            self.inflight_imports.lock().unwrap().insert(id.into());
            return Ok(json!({"attemptId":r.attempt_id}));
        }
        if method != "blender.page" {
            return Err(error("Unknown Blender receipt operation."));
        }
        let offset = params["offset"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n < bytes.len() && n.is_multiple_of(24576))
            .ok_or_else(|| error("Invalid result offset."))?;
        let end = (offset + 24576).min(bytes.len());
        Ok(
            json!({"offset":offset,"size":bytes.len(),"sha256":hash(&bytes),"base64":base64::engine::general_purpose::STANDARD.encode(&bytes[offset..end]),"next":if end<bytes.len(){Some(end)}else{None}}),
        )
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    struct Fixture {
        state: tempfile::TempDir,
        root: tempfile::TempDir,
        bytes: Vec<u8>,
        store: Results,
    }
    impl Fixture {
        fn new() -> Self {
            let state = tempfile::tempdir().unwrap();
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir(root.path().join("assets")).unwrap();
            let mut doc=serde_json::to_vec(&json!({"asset":{"version":"2.0","generator":"cadre-fixture"},"nodes":[{"mesh":0}],"meshes":[{"primitives":[{}]}]})).unwrap();
            while !doc.len().is_multiple_of(4) {
                doc.push(b' ');
            }
            let mut bytes = b"glTF".to_vec();
            bytes.extend(2u32.to_le_bytes());
            bytes.extend(((doc.len() + 20) as u32).to_le_bytes());
            bytes.extend((doc.len() as u32).to_le_bytes());
            bytes.extend(0x4e4f534au32.to_le_bytes());
            bytes.extend(doc);
            std::fs::write(root.path().join("assets/source.glb"), &bytes).unwrap();
            let store = Results::new(state.path().to_owned());
            Self {
                state,
                root,
                bytes,
                store,
            }
        }
        fn changed_bytes(&self) -> Vec<u8> {
            let mut bytes = self.bytes.clone();
            let index = bytes
                .windows(13)
                .position(|w| w == b"cadre-fixture")
                .unwrap();
            bytes[index] = b'C';
            validate(&bytes).unwrap();
            bytes
        }
        fn begin(&self) -> String {
            self.store
                .begin(
                    "root-one".into(),
                    &json!({"path":"assets/source.glb","expectedGameId":"game-one"}),
                    hash(&self.bytes),
                    json!({"operation":"repair"}),
                    "Blender 4.5.3".into(),
                )
                .unwrap()
        }
        fn ready(&self) -> String {
            let id = self.begin();
            self.store
                .finish(
                    &id,
                    "tab-one".into(),
                    1,
                    self.bytes.clone(),
                    None,
                    json!({"before":{"triangles":2},"after":{"triangles":2}}),
                )
                .unwrap();
            id
        }
        fn call(&self, method: &str, params: Value) -> StudioResult<Value> {
            self.store
                .call("root-one", "tab-one", 1, method, &params, self.root.path())
        }
        fn status(&self) -> String {
            self.call("blender.history", json!({})).unwrap()["receipts"][0]["status"]
                .as_str()
                .unwrap()
                .into()
        }
        fn edit(&self, id: &str, edit: impl FnOnce(&mut Receipt)) {
            let directory = self.store.directory().unwrap();
            let mut r = Results::receipt(&directory, id).unwrap();
            edit(&mut r);
            Results::save(&directory, &r).unwrap();
        }
    }
    fn save_receipt(f: &Fixture) -> (String, Value) {
        let id = f.ready();
        let event = uuid::Uuid::new_v4().to_string();
        let editor = uuid::Uuid::new_v4().to_string();
        f.edit(
            &id,
            |r| {
                r.report =
                    json!({"exportChatId":"chat-one","saveEventId":event,"editor":{"id":editor}})
            },
        );
        let history = f.call("blender.history", json!({})).unwrap();
        let view = history["receipts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap();
        let params = json!({"id":editor,"saveId":event,"resultId":id,"expectedGameId":"game-one","expectedResultStatus":view["status"],"expectedInspection":view["inspection"]});
        (id, params)
    }
    #[test]
    fn closed_save_result_cannot_race_a_new_import_even_after_editor_write_failure() {
        let f = Fixture::new();
        let (id, params) = save_receipt(&f);
        let result =
            f.store
                .close_save_review("root-one", Some("chat-one"), f.root.path(), &params, |_| {
                    Err(error("simulated editor write failure"))
                });
        assert!(result.is_err());
        assert!(f
            .call(
                "blender.importing",
                json!({"id":id,"expectedGameId":"game-one"})
            )
            .is_err());
        assert!(f
            .call(
                "blender.restore",
                json!({"id":id,"expectedGameId":"game-one"})
            )
            .is_err());
        let view = f.call("blender.history", json!({})).unwrap()["receipts"][0].clone();
        let mut retry = params;
        retry["expectedInspection"] = view["inspection"].clone();
        assert!(f
            .store
            .close_save_review(
                "root-one",
                Some("chat-one"),
                f.root.path(),
                &retry,
                |status| Ok(json!({"closed":true,"status":status}))
            )
            .is_ok());
    }
    #[test]
    fn closure_serializes_with_import_and_rejects_changed_or_active_outcomes() {
        let f = Fixture::new();
        let (id, params) = save_receipt(&f);
        let rendezvous = std::sync::Barrier::new(2);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let closer = scope.spawn(|| {
                f.store.close_save_review(
                    "root-one",
                    Some("chat-one"),
                    f.root.path(),
                    &params,
                    |_| {
                        entered_tx.send(()).unwrap();
                        rendezvous.wait();
                        Ok(json!({"closed":true}))
                    },
                )
            });
            entered_rx.recv().unwrap();
            let importer = scope.spawn(|| {
                f.call(
                    "blender.importing",
                    json!({"id":id,"expectedGameId":"game-one"}),
                )
            });
            rendezvous.wait();
            assert!(closer.join().unwrap().is_ok());
            assert!(importer.join().unwrap().is_err());
        });
        let (id, params) = save_receipt(&f);
        f.call(
            "blender.importing",
            json!({"id":id,"expectedGameId":"game-one"}),
        )
        .unwrap();
        assert!(f
            .store
            .close_save_review(
                "root-one",
                Some("chat-one"),
                f.root.path(),
                &params,
                |_| panic!("active import closed")
            )
            .is_err());
    }
    #[test]
    fn a_current_binding_pins_imported_review_until_exact_acknowledgement_or_restart() {
        let f = Fixture::new();
        let (id, mut params) = save_receipt(&f);
        let intent = uuid::Uuid::new_v4().to_string();
        f.edit(&id, |r| {
            r.status = "imported".into();
            r.report["putBack"] = json!({"id":intent,"boot":f.store.boot,"phase":"active"});
        });
        f.store.pending_bindings.lock().unwrap().insert(
            id.clone(),
            PendingBinding {
                intent: intent.clone(),
                scope: "tab-one".into(),
                generation: 1,
                token: "secret-token".into(),
            },
        );
        let view = f.call("blender.history", json!({})).unwrap()["receipts"][0].clone();
        assert_eq!(view["bindingActive"], true);
        params["expectedResultStatus"] = view["status"].clone();
        params["expectedInspection"] = view["inspection"].clone();
        assert!(f
            .store
            .close_save_review(
                "root-one",
                Some("chat-one"),
                f.root.path(),
                &params,
                |_| panic!("active binding closed")
            )
            .is_err());
        assert!(f.call("blender.forget", json!({"id":id})).is_err());
        assert!(f
            .call(
                "blender.bindingEnded",
                json!({"id":id,"intentId":"old-intent"})
            )
            .is_err());
        for (scope, generation, token) in [
            ("other-tab", 1, "secret-token"),
            ("tab-one", 2, "secret-token"),
            ("tab-one", 1, "history-visible-id"),
        ] {
            assert!(f
                .store
                .call(
                    "root-one",
                    scope,
                    generation,
                    "blender.bindingEnded",
                    &json!({"id":id,"intentId":intent,"settlementToken":token}),
                    f.root.path()
                )
                .is_err());
        }
        f.call(
            "blender.bindingEnded",
            json!({"id":id,"intentId":intent,"settlementToken":"secret-token"}),
        )
        .unwrap();
        let view = f.call("blender.history", json!({})).unwrap()["receipts"][0].clone();
        assert_eq!(view["bindingActive"], false);
        params["expectedInspection"] = view["inspection"].clone();
        assert!(f
            .store
            .close_save_review(
                "root-one",
                Some("chat-one"),
                f.root.path(),
                &params,
                |_| Ok(json!({"closed":true}))
            )
            .is_ok());
        f.edit(&id, |r| {
            r.report.as_object_mut().unwrap().remove("reviewClosure");
            r.report["putBack"]["phase"] = json!("active");
        });
        let restarted = Results::new(f.state.path().into());
        let view = restarted
            .call(
                "root-one",
                "new-tab",
                2,
                "blender.history",
                &json!({}),
                f.root.path(),
            )
            .unwrap()["receipts"][0]
            .clone();
        assert_eq!(view["bindingActive"], false);
        assert_eq!(view["report"]["bindingOutcome"]["status"], "uncertain");
        params["expectedInspection"] = view["inspection"].clone();
        assert!(restarted
            .close_save_review(
                "root-one",
                Some("chat-one"),
                f.root.path(),
                &params,
                |_| Ok(json!({"closed":true}))
            )
            .is_ok());
    }
    #[test]
    fn missing_receipt_requires_explicit_inspection_and_damage_is_not_missing() {
        let f = Fixture::new();
        let (id, mut params) = save_receipt(&f);
        f.call("blender.forget", json!({"id":id})).unwrap();
        assert!(f
            .store
            .close_save_review(
                "root-one",
                Some("chat-one"),
                f.root.path(),
                &params,
                |_| panic!("uninspected missing receipt closed")
            )
            .is_err());
        params["expectedResultStatus"] = json!("missing-receipt");
        params["expectedInspection"] = json!("missing-receipt");
        assert!(f
            .store
            .close_save_review(
                "root-one",
                Some("chat-one"),
                f.root.path(),
                &params,
                |status| Ok(json!(status))
            )
            .is_ok());
        std::fs::write(
            f.store.directory().unwrap().join(format!("{id}.json")),
            b"damaged",
        )
        .unwrap();
        assert!(f
            .store
            .close_save_review(
                "root-one",
                Some("chat-one"),
                f.root.path(),
                &params,
                |_| panic!("damaged receipt treated as missing")
            )
            .is_err());
    }
    #[test]
    fn missing_metadata_does_not_release_an_inflight_import_or_binding() {
        let f = Fixture::new();
        let (id, mut params) = save_receipt(&f);
        f.call(
            "blender.importing",
            json!({"id":id,"expectedGameId":"game-one"}),
        )
        .unwrap();
        std::fs::remove_file(f.store.directory().unwrap().join(format!("{id}.json"))).unwrap();
        params["expectedResultStatus"] = json!("missing-receipt");
        params["expectedInspection"] = json!("missing-receipt");
        assert!(f
            .store
            .close_save_review(
                "root-one",
                Some("chat-one"),
                f.root.path(),
                &params,
                |_| panic!("live import released through missing metadata")
            )
            .is_err());
        f.store.inflight_imports.lock().unwrap().remove(&id);
        f.store.pending_bindings.lock().unwrap().insert(
            id.clone(),
            PendingBinding {
                intent: "binding-intent".into(),
                scope: "tab-one".into(),
                generation: 1,
                token: "secret-token".into(),
            },
        );
        assert!(f
            .store
            .close_save_review(
                "root-one",
                Some("chat-one"),
                f.root.path(),
                &params,
                |_| panic!("live binding released through missing metadata")
            )
            .is_err());
        assert!(f.call("blender.forgetStored", json!({"id":id})).is_err());
    }
    #[test]
    fn pending_binding_pins_readable_pre_intent_metadata_during_cleanup_and_retention() {
        let f = Fixture::new();
        let (id, _) = save_receipt(&f);
        f.store.pending_bindings.lock().unwrap().insert(
            id.clone(),
            PendingBinding {
                intent: "intent".into(),
                scope: "tab-one".into(),
                generation: 1,
                token: "secret".into(),
            },
        );
        f.edit(&id, |r| {
            r.report.as_object_mut().unwrap().remove("putBack");
            r.created_at = now() - RECEIPT_DAYS - 1;
        });
        for method in ["blender.forget", "blender.discard", "blender.restore"] {
            assert!(f
                .call(method, json!({"id":id,"expectedGameId":"game-one"}))
                .is_err());
        }
        assert_eq!(
            f.call("blender.history", json!({})).unwrap()["receipts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(f
            .store
            .directory()
            .unwrap()
            .join(format!("{id}.json"))
            .exists());
    }
    #[test]
    fn native_closure_rechecks_imported_integrity_after_the_final_ui_inspection() {
        let f = Fixture::new();
        let (id, mut params) = save_receipt(&f);
        let imported = "assets/imported/result.glb";
        std::fs::create_dir_all(f.root.path().join("assets/imported")).unwrap();
        std::fs::write(f.root.path().join(imported), &f.bytes).unwrap();
        f.edit(&id, |r| {
            r.status = "imported".into();
            r.imported_path = Some(imported.into());
        });
        let view = f.call("blender.history", json!({})).unwrap()["receipts"][0].clone();
        assert_eq!(view["importedIntegrity"], "verified");
        params["expectedResultStatus"] = view["status"].clone();
        params["expectedInspection"] = view["inspection"].clone();
        std::fs::remove_file(f.root.path().join(imported)).unwrap();
        assert!(f
            .store
            .close_save_review(
                "root-one",
                Some("chat-one"),
                f.root.path(),
                &params,
                |_| panic!("changed imported integrity passed native inspection")
            )
            .is_err());
        let view = f.call("blender.history", json!({})).unwrap()["receipts"][0].clone();
        assert_eq!(view["importedIntegrity"], "missing-or-unreadable");
        params["expectedInspection"] = view["inspection"].clone();
        assert!(f
            .store
            .close_save_review(
                "root-one",
                Some("chat-one"),
                f.root.path(),
                &params,
                |_| Ok(json!({"closed":true}))
            )
            .is_ok());
    }
    #[test]
    fn binding_reconciles_exact_durable_game_journal_and_preserves_uncertainty() {
        let f = Fixture::new();
        let id = f.ready();
        let sha = hash(&f.bytes);
        let imported = "assets/imported/result.glb";
        let output = format!("assets/imported/models/{sha}.glb");
        std::fs::create_dir_all(f.root.path().join("assets/imported/models")).unwrap();
        std::fs::create_dir_all(f.root.path().join(".cadre")).unwrap();
        std::fs::write(f.root.path().join(&output), &f.bytes).unwrap();
        std::fs::write(
            f.root.path().join(".cadre-game.json"),
            br#"{"id":"game-one"}"#,
        )
        .unwrap();
        f.edit(&id,|r| { r.status="imported".into(); r.imported_path=Some(imported.into()); r.report=json!({"editor":{"thing":"crate","sourcePath":"assets/source.glb","sourceVersion":r.source_version},"putBack":{"id":uuid::Uuid::new_v4().to_string()}}); });
        let history_id = uuid::Uuid::new_v4().to_string();
        let mut entry = json!({"id":history_id,"status":"prepared","thing":"crate","originalPath":"assets/source.glb","beforeVersion":sha,"after":output,"afterVersion":sha,"source":imported,"sourceVersion":sha,"operation":"blender-edit","blenderResultId":id,"blenderIntentId":Results::receipt(&f.store.directory().unwrap(),&id).unwrap().report["putBack"]["id"]});
        let journal = f.root.path().join(".cadre/model-action-versions.json");
        for status in ["prepared", "applied", "rolled-back"] {
            entry["status"] = json!(status);
            std::fs::write(
                &journal,
                serde_json::to_vec(&json!({"version":1,"entries":[entry]})).unwrap(),
            )
            .unwrap();
            let view = f.call("blender.history", json!({})).unwrap();
            assert_eq!(
                view["receipts"][0]["report"]["bindingOutcome"]["status"],
                status
            );
            assert_eq!(
                view["receipts"][0]["report"]["bindingOutcome"]["historyId"],
                history_id
            );
        }
        let restarted = Results::new(f.state.path().into());
        assert_eq!(
            restarted
                .call(
                    "root-one",
                    "new-tab",
                    2,
                    "blender.history",
                    &json!({}),
                    f.root.path()
                )
                .unwrap()["receipts"][0]["report"]["bindingOutcome"]["status"],
            "rolled-back"
        );
        let exact_intent = entry["blenderIntentId"].clone();
        entry["blenderIntentId"] = json!(uuid::Uuid::new_v4().to_string());
        std::fs::write(
            &journal,
            serde_json::to_vec(&json!({"version":1,"entries":[entry]})).unwrap(),
        )
        .unwrap();
        assert_eq!(
            f.call("blender.history", json!({})).unwrap()["receipts"][0]["report"]
                ["bindingOutcome"]["status"],
            "uncertain"
        );
        entry["blenderIntentId"] = exact_intent;
        entry["sourceVersion"] = json!("f".repeat(64));
        std::fs::write(
            &journal,
            serde_json::to_vec(&json!({"version":1,"entries":[entry]})).unwrap(),
        )
        .unwrap();
        assert_eq!(
            f.call("blender.history", json!({})).unwrap()["receipts"][0]["report"]
                ["bindingOutcome"]["status"],
            "uncertain"
        );
    }
    #[test]
    fn save_exports_retain_exact_chat_through_restore_and_import_authorization() {
        let f = Fixture::new();
        let id = f.ready();
        f.edit(&id, |receipt| {
            receipt.report["exportChatId"] = json!("original-chat");
        });
        let p = json!({"id":id});
        assert!(f
            .store
            .authorize_save_result("root-one", Some("original-chat"), &p)
            .is_ok());
        assert!(f
            .store
            .authorize_save_result("root-one", Some("another-chat"), &p)
            .is_err());
        assert!(f.store.authorize_save_result("root-one", None, &p).is_err());
        assert!(f
            .store
            .authorize_save_result("root-two", Some("original-chat"), &p)
            .is_err());
        f.edit(&id, |receipt| {
            receipt.report["exportChatId"] = Value::Null;
        });
        assert!(f.store.authorize_save_result("root-one", None, &p).is_ok());
        assert!(f
            .store
            .authorize_save_result("root-one", Some("original-chat"), &p)
            .is_err());
    }
    #[test]
    fn late_export_acknowledgement_failure_keeps_published_result_and_recovery_receipt() {
        let f = Fixture::new();
        let id = f.ready();
        f.store.fail(&id).unwrap();
        assert_eq!(f.status(), "ready");
        let page = f.call("blender.page", json!({"id":id,"offset":0})).unwrap();
        assert_eq!(page["sha256"], hash(&f.bytes));
    }
    #[test]
    fn restart_retains_report_and_actual_digest_but_requires_confirmed_restore() {
        let mut f = Fixture::new();
        let id = f.ready();
        f.store = Results::new(f.state.path().to_owned());
        assert_eq!(f.status(), "ready");
        assert!(f.call("blender.page", json!({"id":id,"offset":0})).is_err());
        let view = f
            .call(
                "blender.restore",
                json!({"id":id,"expectedGameId":"game-one"}),
            )
            .unwrap();
        assert_eq!(view["sha256"], hash(&f.bytes));
        assert_eq!(view["report"]["after"]["triangles"], 2);
        let page = f.call("blender.page", json!({"id":id,"offset":0})).unwrap();
        assert_eq!(page["sha256"], hash(&f.bytes));
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(page["base64"].as_str().unwrap())
                .unwrap(),
            f.bytes
        );
    }
    #[test]
    fn history_never_grants_authority_across_root_tab_generation_or_game() {
        let f = Fixture::new();
        let id = f.ready();
        for (root, tab, generation) in [
            ("root-two", "tab-one", 1),
            ("root-one", "other", 1),
            ("root-one", "tab-one", 2),
        ] {
            assert!(f
                .store
                .call(
                    root,
                    tab,
                    generation,
                    "blender.page",
                    &json!({"id":id,"offset":0}),
                    f.root.path()
                )
                .is_err());
        }
        assert!(f
            .call(
                "blender.restore",
                json!({"id":id,"expectedGameId":"another-game"})
            )
            .is_err());
        f.store.clear();
        assert_eq!(f.status(), "ready");
        assert!(f.call("blender.page", json!({"id":id,"offset":0})).is_err());
        assert!(f
            .store
            .call(
                "root-two",
                "tab-one",
                1,
                "blender.restore",
                &json!({"id":id,"expectedGameId":"game-one"}),
                f.root.path()
            )
            .is_err());
    }
    #[test]
    fn uncertain_execution_becomes_interrupted_after_restart_and_is_never_replayed() {
        let mut f = Fixture::new();
        let id = f.begin();
        assert_eq!(f.status(), "running");
        assert!(f.call("blender.forget", json!({"id":id})).is_err());
        f.store = Results::new(f.state.path().to_owned());
        assert_eq!(f.status(), "interrupted");
        assert!(f
            .call(
                "blender.restore",
                json!({"id":id,"expectedGameId":"game-one"})
            )
            .is_err());
        assert!(!f
            .state
            .path()
            .join("blender-receipts")
            .join(format!("{id}.glb"))
            .exists());
    }
    #[test]
    fn missing_tampered_and_stale_results_are_explicit_and_refused() {
        for defect in ["missing", "tampered", "stale"] {
            let f = Fixture::new();
            let id = f.ready();
            let output = f.store.directory().unwrap().join(format!("{id}.glb"));
            match defect {
                "missing" => std::fs::remove_file(output).unwrap(),
                "tampered" => std::fs::write(output, f.changed_bytes()).unwrap(),
                _ => std::fs::write(f.root.path().join("assets/source.glb"), f.changed_bytes())
                    .unwrap(),
            };
            assert_eq!(f.status(), defect);
            assert!(f
                .call(
                    "blender.restore",
                    json!({"id":id,"expectedGameId":"game-one"})
                )
                .is_err());
            assert!(f.call("blender.page", json!({"id":id,"offset":0})).is_err());
        }
    }
    #[test]
    fn custody_links_are_refused_and_cleanup_never_follows_them() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let id = f.ready();
        let output = f.store.directory().unwrap().join(format!("{id}.glb"));
        std::fs::remove_file(&output).unwrap();
        symlink(f.root.path().join("assets/source.glb"), &output).unwrap();
        assert_eq!(f.status(), "tampered");
        f.call("blender.forget", json!({"id":id})).unwrap();
        assert_eq!(
            std::fs::read(f.root.path().join("assets/source.glb")).unwrap(),
            f.bytes
        );
        let other = Fixture::new();
        let id = other.ready();
        let path = other.store.directory().unwrap().join(format!("{id}.glb"));
        std::fs::remove_file(&path).unwrap();
        std::fs::hard_link(other.root.path().join("assets/source.glb"), path).unwrap();
        assert_eq!(other.status(), "tampered");
    }
    #[test]
    fn expiry_removes_only_private_payload_then_receipt_after_documented_retention() {
        let f = Fixture::new();
        let id = f.ready();
        f.edit(&id, |r| r.created_at = now() - OUTPUT_DAYS);
        assert_eq!(f.status(), "expired");
        assert!(!f
            .store
            .directory()
            .unwrap()
            .join(format!("{id}.glb"))
            .exists());
        assert!(f
            .call(
                "blender.restore",
                json!({"id":id,"expectedGameId":"game-one"})
            )
            .is_err());
        f.edit(&id, |r| r.created_at = now() - RECEIPT_DAYS);
        assert_eq!(
            f.call("blender.history", json!({})).unwrap()["receipts"],
            json!([])
        );
        assert_eq!(
            std::fs::read(f.root.path().join("assets/source.glb")).unwrap(),
            f.bytes
        );
    }
    #[test]
    fn bounded_capacity_rejects_new_work_without_evicting_unreviewed_outputs() {
        let f = Fixture::new();
        let ids: Vec<_> = (0..8).map(|_| f.ready()).collect();
        assert!(f.store.admit().is_err());
        assert_eq!(
            f.call("blender.history", json!({})).unwrap()["receipts"]
                .as_array()
                .unwrap()
                .len(),
            8
        );
        f.call("blender.discard", json!({"id":ids[0]})).unwrap();
        f.store.admit().unwrap();
        assert_eq!(
            f.call("blender.history", json!({})).unwrap()["receipts"]
                .as_array()
                .unwrap()
                .len(),
            8
        );
        for _ in 8..64 {
            let id = f.begin();
            f.store.fail(&id).unwrap();
        }
        assert!(f.store.admit().is_err());
        f.call("blender.forget", json!({"id":ids[0]})).unwrap();
        f.store.admit().unwrap();
    }
    #[test]
    fn imported_receipt_checks_actual_asset_and_survives_restart_without_payload() {
        let mut f = Fixture::new();
        let id = f.ready();
        let path = f.root.path().join("assets/imported.glb");
        std::fs::write(&path, &f.bytes).unwrap();
        assert!(f
            .call(
                "blender.imported",
                json!({"id":id,"path":"assets/imported.glb","version":"wrong"})
            )
            .is_err());
        let attempt = f
            .call(
                "blender.importing",
                json!({"id":id,"expectedGameId":"game-one"}),
            )
            .unwrap();
        assert!(f.call("blender.imported",json!({"id":id,"expectedGameId":"game-one","attemptId":attempt["attemptId"],"path":"assets/imported.glb","version":"wrong"})).is_err());
        std::fs::write(&path, f.changed_bytes()).unwrap();
        assert!(f.call("blender.imported",json!({"id":id,"expectedGameId":"game-one","attemptId":attempt["attemptId"],"path":"assets/imported.glb","version":hash(&f.bytes)})).is_err());
        std::fs::write(&path, &f.bytes).unwrap();
        let receipt=f.call("blender.imported",json!({"id":id,"expectedGameId":"game-one","attemptId":attempt["attemptId"],"path":"assets/imported.glb","version":hash(&f.bytes)})).unwrap();
        assert_eq!(receipt["status"], "imported");
        assert!(!f
            .store
            .directory()
            .unwrap()
            .join(format!("{id}.glb"))
            .exists());
        f.store = Results::new(f.state.path().to_owned());
        let view = f.call("blender.history", json!({})).unwrap();
        assert_eq!(view["receipts"][0]["importedPath"], "assets/imported.glb");
        assert_eq!(view["receipts"][0]["importedIntegrity"], "verified");
        f.call("blender.forget", json!({"id":id})).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), f.bytes);
    }
    #[test]
    fn uncertain_import_is_durable_and_requires_duplicate_risk_reconciliation() {
        let mut f = Fixture::new();
        let id = f.ready();
        let attempt = f
            .call(
                "blender.importing",
                json!({"id":id,"expectedGameId":"game-one"}),
            )
            .unwrap();
        assert_eq!(f.status(), "importing");
        assert!(f.call("blender.forget", json!({"id":id})).is_err());
        assert!(f.call("blender.discard", json!({"id":id})).is_err());
        assert!(f
            .call(
                "blender.importing",
                json!({"id":id,"expectedGameId":"game-one"})
            )
            .is_err());
        f.store = Results::new(f.state.path().to_owned());
        assert_eq!(f.status(), "import-uncertain");
        assert!(f
            .call(
                "blender.restore",
                json!({"id":id,"expectedGameId":"game-one"})
            )
            .is_err());
        assert!(f.call("blender.page", json!({"id":id,"offset":0})).is_err());
        f.call(
            "blender.restore",
            json!({"id":id,"expectedGameId":"game-one","reconcileUncertain":true}),
        )
        .unwrap();
        assert_eq!(f.status(), "ready");
        let next = f
            .call(
                "blender.importing",
                json!({"id":id,"expectedGameId":"game-one"}),
            )
            .unwrap();
        assert_ne!(attempt["attemptId"], next["attemptId"]);
        std::fs::write(f.root.path().join("assets/imported.glb"), &f.bytes).unwrap();
        assert!(f.call("blender.imported",json!({"id":id,"expectedGameId":"game-one","attemptId":attempt["attemptId"],"path":"assets/imported.glb","version":hash(&f.bytes)})).is_err());
    }
    #[test]
    fn live_import_evidence_is_protected_until_the_matching_host_attempt_settles() {
        let f = Fixture::new();
        let id = f.ready();
        let attempt = f
            .call(
                "blender.importing",
                json!({"id":id,"expectedGameId":"game-one"}),
            )
            .unwrap();
        assert!(f
            .store
            .call(
                "other-root",
                "other-tab",
                1,
                "blender.forgetStored",
                &json!({"id":id}),
                f.root.path()
            )
            .is_err());
        let metadata = f.store.directory().unwrap().join(format!("{id}.json"));
        let intact_metadata = std::fs::read(&metadata).unwrap();
        std::fs::write(&metadata, b"damaged during a live import").unwrap();
        assert!(f
            .store
            .call(
                "other-root",
                "other-tab",
                1,
                "blender.forgetStored",
                &json!({"id":id}),
                f.root.path()
            )
            .is_err());
        assert!(metadata.exists());
        std::fs::write(&metadata, intact_metadata).unwrap();
        assert!(f
            .call(
                "blender.restore",
                json!({"id":id,"expectedGameId":"game-one","reconcileUncertain":true})
            )
            .is_err());
        // The live-attempt guard is independent of persisted state and expiry. Even an
        // owner-modified receipt cannot make cleanup race a host import outside this store.
        f.edit(&id, |r| {
            r.status = "ready".into();
            r.created_at = now() - RECEIPT_DAYS - 1;
        });
        for method in ["blender.forget", "blender.discard", "blender.restore"] {
            assert!(f
                .call(method, json!({"id":id,"expectedGameId":"game-one"}))
                .is_err());
        }
        assert!(f
            .store
            .directory()
            .unwrap()
            .join(format!("{id}.json"))
            .exists());
        assert!(f
            .store
            .directory()
            .unwrap()
            .join(format!("{id}.glb"))
            .exists());
        f.edit(&id, |r| {
            r.status = "importing".into();
            r.created_at = now();
        });
        f.call(
            "blender.importEnded",
            json!({"id":id,"attemptId":attempt["attemptId"]}),
        )
        .unwrap();
        assert_eq!(f.status(), "import-uncertain");
        assert!(f
            .call(
                "blender.restore",
                json!({"id":id,"expectedGameId":"game-one"})
            )
            .is_err());
        f.call(
            "blender.restore",
            json!({"id":id,"expectedGameId":"game-one","reconcileUncertain":true}),
        )
        .unwrap();
        assert_eq!(f.status(), "ready");
    }
    #[test]
    fn crash_boundary_leftovers_never_publish_and_known_temporary_files_are_recovered() {
        let mut f = Fixture::new();
        let id = f.begin();
        let directory = f.store.directory().unwrap();
        // Simulate payload publication before ready metadata, and an interrupted atomic write.
        std::fs::write(directory.join(format!("{id}.glb")), &f.bytes).unwrap();
        let temporary = directory.join(format!(".pending-{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&temporary, b"unfinished").unwrap();
        f.store = Results::new(f.state.path().to_owned());
        assert_eq!(f.status(), "interrupted");
        assert!(!temporary.exists());
        assert!(f
            .call(
                "blender.restore",
                json!({"id":id,"expectedGameId":"game-one"})
            )
            .is_err());
        f.call("blender.forget", json!({"id":id})).unwrap();
        assert!(!directory.join(format!("{id}.glb")).exists());
        assert_eq!(
            std::fs::read(f.root.path().join("assets/source.glb")).unwrap(),
            f.bytes
        );
    }
    #[test]
    fn global_storage_cleanup_never_grants_foreign_result_authority() {
        let f = Fixture::new();
        let id = f.ready();
        assert!(f.call("blender.forgetStored", json!({"id":id})).is_err());
        let call = |method: &str, params: Value| {
            f.store
                .call("other-root", "other-tab", 1, method, &params, f.root.path())
        };
        let storage = call("blender.storage", json!({})).unwrap();
        assert_eq!(storage["totalReceipts"], 1);
        let entry = &storage["receipts"][0];
        assert_eq!(entry["id"], id);
        assert_eq!(entry["status"], "retained-unverified");
        assert_eq!(entry.as_object().unwrap().len(), 3);
        assert!(call("blender.page", json!({"id":id,"offset":0})).is_err());
        assert!(call(
            "blender.restore",
            json!({"id":id,"expectedGameId":"game-one"})
        )
        .is_err());
        call("blender.forgetStored", json!({"id":id})).unwrap();
        assert_eq!(
            f.call("blender.history", json!({})).unwrap()["receipts"],
            json!([])
        );
        assert_eq!(
            std::fs::read(f.root.path().join("assets/source.glb")).unwrap(),
            f.bytes
        );
    }
    #[test]
    fn orphan_payloads_have_only_explicit_private_cleanup_and_no_result_authority() {
        let f = Fixture::new();
        let id = f.ready();
        let directory = f.store.directory().unwrap();
        std::fs::remove_file(directory.join(format!("{id}.json"))).unwrap();
        let storage = f.call("blender.storage", json!({})).unwrap();
        assert_eq!(storage["receipts"][0]["status"], "orphan-output");
        assert_eq!(storage["receipts"][0]["id"], id);
        assert!(f.call("blender.page", json!({"id":id,"offset":0})).is_err());
        assert!(f
            .call(
                "blender.restore",
                json!({"id":id,"expectedGameId":"game-one"})
            )
            .is_err());
        f.call("blender.forgetStored", json!({"id":id})).unwrap();
        assert!(!directory.join(format!("{id}.glb")).exists());
        assert_eq!(
            std::fs::read(f.root.path().join("assets/source.glb")).unwrap(),
            f.bytes
        );
    }
    #[test]
    fn malformed_metadata_and_directory_links_fail_closed() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let id = f.ready();
        std::fs::write(
            f.store.directory().unwrap().join(format!("{id}.json")),
            b"broken",
        )
        .unwrap();
        assert!(f.call("blender.history", json!({})).is_err());
        assert!(f.store.admit().is_err());
        assert_eq!(
            f.call("blender.storage", json!({})).unwrap()["receipts"][0]["status"],
            "damaged-metadata"
        );
        f.call("blender.forgetStored", json!({"id":id})).unwrap();
        f.store.admit().unwrap();
        let state = tempfile::tempdir().unwrap();
        symlink(f.root.path(), state.path().join("blender-receipts")).unwrap();
        assert!(Results::new(state.path().into()).admit().is_err());
    }
}
