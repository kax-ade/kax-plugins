//! A fixed, digest-verified official application in daemon-private storage. Never changes choice.
use super::{error, hash, io, receipts, StudioResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub const VERSION: &str = "5.2.1";
#[cfg(not(windows))]
pub const URL: &str =
    "https://download.blender.org/release/Blender5.2/blender-5.2.1-macos-arm64.dmg";
#[cfg(not(windows))]
pub const SHA256: &str = "6409e21de80994db5f4c4a34486b6fd43cea21085b912f7491c53e923acb65a3";
#[cfg(not(windows))]
pub const BYTES: u64 = 346264899;
#[cfg(not(windows))]
const PREFIX: &str = "release-5.2.1-6409e21d-";
#[cfg(not(windows))]
const ARCHIVE: &str = "official.dmg";

#[cfg(windows)]
pub const URL: &str =
    "https://download.blender.org/release/Blender5.2/blender-5.2.1-windows-x64.zip";
#[cfg(windows)]
pub const SHA256: &str = "0e631dad7d0cad6d5d18abdd2e2550f6c0213215334eda00ddbd3d22b96ecb2c";
#[cfg(windows)]
pub const BYTES: u64 = 404_851_964;
#[cfg(windows)]
const PREFIX: &str = "release-5.2.1-0e631dad-";
#[cfg(windows)]
const ARCHIVE: &str = "official.zip";
#[cfg(windows)]
const WINDOWS_ZIP_ROOT: &str = "blender-5.2.1-windows-x64";

const EXPANDED: u64 = 2 * 1024 * 1024 * 1024;
#[cfg(any(target_os = "macos", windows, all(test, unix)))]
const MAX_FILES: usize = 40000;
const RETAINED: usize = 2;
const META_LIMIT: usize = 16384;
type Check<'a> = &'a (dyn Fn() -> StudioResult<()> + Send + Sync);
type Progress = Arc<Mutex<Option<(String, Value)>>>;

/// Host independently constructs this same immutable descriptor before its confirmation.
pub fn release() -> Value {
    json!({"version":VERSION,"url":URL,"sha256":SHA256,"downloadBytes":BYTES,
        "maxExpandedBytes":EXPANDED,"destination":"daemon-private blender-toolchains",
        "action":"download, verify, copy and version-check; do not launch or remember"})
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Installed {
    id: String,
    version: String,
    sha256: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: u8,
    nonce: String,
    installed: Option<Installed>,
}
pub struct Toolchains {
    directory: PathBuf,
    progress: Progress,
    #[cfg(test)]
    download_url: Mutex<Option<String>>,
}
// Release the owned flock explicitly before closing its last parent handle. A concurrent
// fork can briefly inherit the open-file description even when the descriptor is CLOEXEC,
// keeping the kernel flock held until execve() if drop only closes the fd.
struct InstallLock(File);
impl Drop for InstallLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}
pub struct Install {
    directory: PathBuf,
    stage: Option<tempfile::TempDir>,
    _lock: InstallLock,
    id: String,
    expected_revision: String,
    #[cfg(target_os = "macos")]
    mount_device: u64,
    attach_attempted: bool,
    #[cfg(target_os = "macos")]
    mount_inode: u64,
    #[cfg(target_os = "macos")]
    mounted: Option<(PathBuf, u64, u64)>,
    checked: bool,
    progress: Progress,
    scope: String,
    operation: String,
    #[cfg(test)]
    download_url: Option<String>,
}

fn executable(directory: &Path, installed: &Installed) -> PathBuf {
    #[cfg(windows)]
    {
        directory.join(&installed.id).join("blender.exe")
    }
    #[cfg(not(windows))]
    {
        directory
            .join(&installed.id)
            .join("Blender.app/Contents/MacOS/Blender")
    }
}
fn valid_id(id: &str) -> bool {
    id.strip_prefix(PREFIX)
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id))
}
fn record(directory: &Path) -> StudioResult<Option<(Record, String)>> {
    match std::fs::symlink_metadata(directory) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
        Ok(_) => {}
    }
    let directory = receipts::private_directory(directory)?;
    let path = directory.join("current.json");
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::read_dir(&directory)
                .map_err(io)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(io)?
                .iter()
                .any(|e| e.file_name() != "install.lock")
            {
                return Err(error("Blender installation metadata is missing beside retained files. Inspect private storage; no retry was started."));
            }
            return Ok(None);
        }
        Err(e) => return Err(io(e)),
        Ok(_) => {}
    }
    let bytes = receipts::read(&path, META_LIMIT)?;
    let record: Record = serde_json::from_slice(&bytes).map_err(io)?;
    if record.schema != 1
        || uuid::Uuid::parse_str(&record.nonce).is_err()
        || record
            .installed
            .as_ref()
            .is_some_and(|v| !valid_id(&v.id) || v.version != VERSION || v.sha256 != SHA256)
    {
        return Err(error("Private Blender installation metadata is invalid."));
    }
    Ok(Some((record, hash(&bytes))))
}

/// Read-only fallback discovery. Never probes an application or creates storage.
pub fn candidate(state: &Path) -> StudioResult<Option<PathBuf>> {
    let directory = state.join("blender-toolchains");
    let Some((record, _)) = record(&directory)? else {
        return Ok(None);
    };
    let directory = directory.canonicalize().map_err(io)?;
    Ok(record
        .installed
        .map(|v| executable(&directory, &v))
        .filter(|p| {
            p.canonicalize()
                .is_ok_and(|canonical| canonical.starts_with(&directory) && canonical.is_file())
        }))
}

impl Toolchains {
    pub fn new(state: PathBuf) -> Self {
        Self {
            directory: state.join("blender-toolchains"),
            progress: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            download_url: Mutex::new(None),
        }
    }
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn set_test_download_url(&self, url: String) {
        *self.download_url.lock().unwrap() = Some(url);
    }
    pub fn info(&self, scope: &str, operation: Option<&str>) -> StudioResult<Value> {
        let saved = record(&self.directory)?;
        let active = self.progress.lock().unwrap().clone();
        let running = active
            .as_ref()
            .is_some_and(|(_, v)| !matches!(v["phase"].as_str(), Some("complete" | "stopped")));
        let progress = active
            .as_ref()
            .filter(|(owner, value)| {
                owner == scope
                    && operation.is_some_and(|id| value["operationId"].as_str() == Some(id))
            })
            .map(|(_, value)| value.clone());
        let busy = running || lock_busy(&self.directory)?;
        let entries = if self.directory.is_dir() {
            std::fs::read_dir(&self.directory)
                .map_err(io)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(io)?
        } else {
            Vec::new()
        };
        let interrupted = entries
            .iter()
            .any(|e| e.file_name().to_string_lossy().starts_with(".install-"))
            && !busy;
        let retained = entries
            .iter()
            .filter(|e| e.file_name().to_string_lossy().starts_with("release-"))
            .count();
        let orphaned = entries
            .iter()
            .filter(|e| {
                let name = e.file_name();
                name.to_string_lossy().starts_with("release-")
                    && !saved.as_ref().is_some_and(|(r, _)| {
                        r.installed.as_ref().is_some_and(|v| name == v.id.as_str())
                    })
            })
            .count();
        Ok(json!({
            "supported": cfg!(any(
                all(target_os = "macos", target_arch = "aarch64"),
                all(windows, target_arch = "x86_64")
            )),
            "release": release(),
            "revision": saved.as_ref().map(|(_, revision)| revision),
            "installed": saved
                .as_ref()
                .and_then(|(record, _)| record.installed.as_ref())
                .map(|v| json!({
                    "executable": cadre_fs::paths::strip_verbatim(
                        &executable(&self.directory, v).to_string_lossy()
                    ),
                    "version": v.version,
                    "sha256": v.sha256
                })),
            "interrupted": interrupted,
            "busy": busy,
            "retainedCount": retained,
            "orphanedCount": orphaned,
            "progress": progress
        }))
    }
    pub fn begin(&self, params: &Value, scope: &str) -> StudioResult<Install> {
        if params.get("release") != Some(&release()) {
            return Err(error(
                "Review the exact official Blender release before installation.",
            ));
        }
        let operation = params["operationId"]
            .as_str()
            .filter(|v| uuid::Uuid::parse_str(v).is_ok_and(|id| id.to_string() == *v))
            .ok_or_else(|| error("Missing exact Blender installation operation identity."))?;
        let directory = receipts::private_directory(&self.directory)?;
        let lock = lock(&directory)?;
        let previous = record(&directory)?;
        if params.get("expectedInstall")
            != Some(&json!(previous.as_ref().map(|(_, revision)| revision)))
        {
            return Err(error(
                "The private Blender installation changed. Refresh and confirm again.",
            ));
        }
        let entries = std::fs::read_dir(&directory)
            .map_err(io)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(io)?;
        if entries
            .iter()
            .any(|e| e.file_name().to_string_lossy().starts_with(".install-"))
        {
            return Err(error("An earlier Blender installation was interrupted. Inspect its private staging and owned mount before retrying."));
        }
        if entries
            .iter()
            .filter(|e| e.file_name().to_string_lossy().starts_with("release-"))
            .count()
            >= RETAINED
        {
            return Err(error("Two private Blender installations are retained. Inspect private storage before adding another; remembered executables were kept."));
        }
        // Consume the exact confirmation durably before any network/mount side effect.
        let next = Record {
            schema: 1,
            nonce: uuid::Uuid::new_v4().to_string(),
            installed: previous.and_then(|(r, _)| r.installed),
        };
        receipts::write(
            &directory,
            &directory.join("current.json"),
            &serde_json::to_vec(&next).map_err(io)?,
        )?;
        let expected_revision = record(&directory)?.unwrap().1;
        let stage = tempfile::Builder::new()
            .prefix(".install-")
            .tempdir_in(&directory)
            .map_err(io)?;
        let id = format!("{PREFIX}{}", uuid::Uuid::new_v4());
        let install = Install {
            directory,
            stage: Some(stage),
            _lock: lock,
            id,
            expected_revision,
            #[cfg(target_os = "macos")]
            mount_device: 0,
            attach_attempted: false,
            #[cfg(target_os = "macos")]
            mount_inode: 0,
            #[cfg(target_os = "macos")]
            mounted: None,
            checked: false,
            progress: self.progress.clone(),
            scope: scope.into(),
            operation: operation.into(),
            #[cfg(test)]
            download_url: self.download_url.lock().unwrap().clone(),
        };
        install.report("starting", 0);
        Ok(install)
    }
}

fn lock(directory: &Path) -> StudioResult<InstallLock> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let file = options.open(directory.join("install.lock")).map_err(io)?;
    if !file.metadata().map_err(io)?.is_file() {
        return Err(error("Invalid Blender installation lock"));
    }
    file.try_lock()
        .map_err(|_| error("Another process is installing Blender. Wait for it to finish."))?;
    Ok(InstallLock(file))
}
fn lock_busy(directory: &Path) -> StudioResult<bool> {
    let path = directory.join("install.lock");
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(io(e)),
        Ok(meta) if !meta.is_file() || meta.file_type().is_symlink() => {
            return Err(error("Invalid Blender installation lock"))
        }
        Ok(_) => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let file = options.open(path).map_err(io)?;
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            Ok(false)
        }
        Err(_) => Ok(true),
    }
}

impl Install {
    fn stage(&self) -> &Path {
        self.stage.as_ref().unwrap().path()
    }
    #[cfg(target_os = "macos")]
    fn mount(&self) -> PathBuf {
        self.stage().join("mount")
    }
    fn program(&self) -> PathBuf {
        #[cfg(windows)]
        {
            self.stage().join("candidate/blender.exe")
        }
        #[cfg(not(windows))]
        {
            self.stage()
                .join("candidate/Blender.app/Contents/MacOS/Blender")
        }
    }
    fn report(&self, phase: &str, bytes: u64) {
        *self.progress.lock().unwrap() = Some((
            self.scope.clone(),
            json!({"operationId":self.operation,"phase":phase,"bytes":bytes,"total":BYTES}),
        ));
    }
    pub fn finish(&self, result: &StudioResult<Value>) {
        let value = match result {
            Ok(value) => {
                json!({"operationId":self.operation,"phase":"complete","bytes":BYTES,"total":BYTES,"result":value})
            }
            Err(e) => {
                json!({"operationId":self.operation,"phase":"stopped","message":e.message,"total":BYTES})
            }
        };
        *self.progress.lock().unwrap() = Some((self.scope.clone(), value));
    }
    pub async fn download(&self, check: Check<'_>) -> StudioResult<()> {
        check()?;
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.stage().join(ARCHIVE))
            .await
            .map_err(io)?;
        #[cfg(test)]
        let url = self.download_url.as_deref().unwrap_or(URL);
        #[cfg(not(test))]
        let url = URL;
        cadre_plugin_studio_common::http::DaemonHttpTransport::new()
            .download_exact_to(url, &mut file, BYTES, &|bytes| {
                check()
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::Interrupted, e.message))?;
                if let Some(bytes) = bytes {
                    self.report("downloading", bytes);
                }
                Ok(())
            })
            .await
            .map_err(io)?;
        drop(file);
        self.verify_download(check)
    }
    fn verify_download(&self, check: Check<'_>) -> StudioResult<()> {
        self.report("verifying", BYTES);
        let path = self.stage().join(ARCHIVE);
        let mut file = File::open(path).map_err(io)?;
        if file.metadata().map_err(io)?.len() != BYTES {
            return Err(error("Official Blender image has the wrong size."));
        }
        let mut digest = Sha256::new();
        let mut bytes = [0u8; 65536];
        loop {
            check()?;
            let n = file.read(&mut bytes).map_err(io)?;
            if n == 0 {
                break;
            }
            digest.update(&bytes[..n]);
        }
        let observed = digest
            .finalize()
            .iter()
            .map(|n| format!("{n:02x}"))
            .collect::<String>();
        if observed != SHA256 {
            return Err(error("Official Blender image failed its pinned SHA-256 check. Nothing was mounted or published."));
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    pub async fn mount_copy(
        &mut self,
        check: Arc<dyn Fn() -> StudioResult<()> + Send + Sync>,
    ) -> StudioResult<()> {
        check()?;
        self.report("mounting", BYTES);
        std::fs::create_dir(self.mount()).map_err(io)?;
        (self.mount_device, self.mount_inode) = mount_identity(&self.mount())?;
        receipts::write(self.stage(),&self.stage().join("operation.json"),&serde_json::to_vec(&json!({"schema":1,"release":release(),"mount":"mount","device":self.mount_device,"inode":self.mount_inode,"id":self.id})).map_err(io)?)?;
        // Establish the staging name in its parent before an image can remain mounted after a crash.
        File::open(&self.directory)
            .map_err(io)?
            .sync_all()
            .map_err(io)?;
        self.attach_attempted = true;
        // Let attach settle even when the request is cancelled. An uncertain timeout is retained.
        let attached = super::process(
            Path::new("/usr/bin/hdiutil"),
            self.stage(),
            &[
                "attach",
                "-readonly",
                "-nobrowse",
                "-noautoopen",
                "-mountpoint",
                self.mount()
                    .to_str()
                    .ok_or_else(|| error("Invalid private mount path"))?,
                self.stage()
                    .join("official.dmg")
                    .to_str()
                    .ok_or_else(|| error("Invalid private image path"))?,
            ],
            120,
            &|| Ok(()),
        )
        .await?;
        let disk = attached_device(&attached, &self.mount())?;
        let (mounted_device, mounted_inode) = mount_identity(&self.mount())?;
        if mounted_device == self.mount_device || disk_device(&disk)? != mounted_device {
            return Err(error(
                "Official image did not mount its reported device at the owned mountpoint.",
            ));
        }
        self.mounted = Some((disk.clone(), mounted_device, mounted_inode));
        receipts::write(self.stage(), &self.stage().join("operation.json"), &serde_json::to_vec(&json!({"schema":1,"release":release(),"mount":"mount","device":self.mount_device,"inode":self.mount_inode,"id":self.id,"mountedDisk":disk,"mountedDevice":mounted_device,"mountedInode":mounted_inode})).map_err(io)?)?;
        check()?;
        self.report("copying", BYTES);
        std::fs::create_dir(self.stage().join("candidate")).map_err(io)?;
        let app = self.mount().join("Blender.app");
        let destination = self.stage().join("candidate/Blender.app");
        tokio::task::spawn_blocking(move || copy_app(&app, &destination, check.as_ref()))
            .await
            .map_err(io)??;
        Ok(())
    }
    #[cfg(windows)]
    pub async fn mount_copy(
        &mut self,
        check: Arc<dyn Fn() -> StudioResult<()> + Send + Sync>,
    ) -> StudioResult<()> {
        check()?;
        self.report("copying", BYTES);
        let archive = self.stage().join(ARCHIVE);
        let destination = self.stage().join("candidate");
        std::fs::create_dir(&destination).map_err(io)?;
        tokio::task::spawn_blocking(move || {
            extract_windows_zip(&archive, &destination, check.as_ref())
        })
        .await
        .map_err(io)??;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    pub async fn mount_copy(
        &mut self,
        _: Arc<dyn Fn() -> StudioResult<()> + Send + Sync>,
    ) -> StudioResult<()> {
        Err(error(
            "Official Blender installation requires Apple Silicon macOS or Windows x64.",
        ))
    }
    pub async fn probe(&mut self, check: Check<'_>) -> StudioResult<()> {
        check()?;
        self.report("checking", BYTES);
        let scratch = tempfile::tempdir_in(self.stage()).map_err(io)?;
        let version = super::probe(&self.program(), scratch.path(), check).await?;
        let parsed = version
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("Blender "))
            .and_then(|rest| rest.split_whitespace().next());
        if parsed != Some(VERSION) {
            return Err(error(
                "Copied Blender did not report the exact pinned version 5.2.1.",
            ));
        }
        self.checked = true;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    pub async fn detach(&mut self) -> StudioResult<()> {
        if !self.attach_attempted {
            return Ok(());
        }
        self.report("cleaning up", BYTES);
        let Some((disk, mounted_device, mounted_inode)) = self.mounted.as_ref() else {
            return Err(error("Blender image attach ownership was uncertain. Private staging was retained; inspect the owned mount before retrying."));
        };
        if mount_identity(&self.mount())? != (*mounted_device, *mounted_inode)
            || disk_device(disk)? != *mounted_device
        {
            return Err(error("The owned Blender mount changed. No replacement mount was detached; inspect retained staging."));
        }
        super::process(
            Path::new("/usr/bin/hdiutil"),
            self.stage(),
            &[
                "detach",
                disk.to_str()
                    .ok_or_else(|| error("Invalid owned Blender disk identity"))?,
            ],
            60,
            &|| Ok(()),
        )
        .await?;
        if mount_identity(&self.mount())? != (self.mount_device, self.mount_inode) {
            return Err(error(
                "Private Blender mount remains attached; staging was retained.",
            ));
        }
        self.attach_attempted = false;
        self.mounted = None;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    pub async fn detach(&mut self) -> StudioResult<()> {
        Ok(())
    }
    /// Caller holds the native publication/cancellation gate and has just rechecked custody.
    pub fn publish(&mut self, check: Check<'_>) -> StudioResult<Value> {
        check()?;
        if !self.checked || self.attach_attempted {
            return Err(error(
                "Only a fully checked, detached Blender candidate can be published.",
            ));
        }
        if record(&self.directory)?.map(|(_, r)| r).as_deref()
            != Some(self.expected_revision.as_str())
        {
            return Err(error(
                "Private installation metadata changed; candidate was not published.",
            ));
        }
        let installed = Installed {
            id: self.id.clone(),
            version: VERSION.into(),
            sha256: SHA256.into(),
        };
        let target = self.directory.join(&self.id);
        if target.try_exists().map_err(io)? {
            return Err(error(
                "An immutable Blender installation already uses this identity.",
            ));
        }
        #[cfg(unix)]
        {
            // Flush the directory entry naming Blender.app before publishing its immutable parent.
            File::open(self.stage().join("candidate"))
                .map_err(io)?
                .sync_all()
                .map_err(io)?;
        }
        std::fs::rename(self.stage().join("candidate"), &target).map_err(io)?;
        #[cfg(unix)]
        File::open(&self.directory)
            .map_err(io)?
            .sync_all()
            .map_err(io)?;
        check()?;
        let record = Record {
            schema: 1,
            nonce: uuid::Uuid::new_v4().to_string(),
            installed: Some(installed.clone()),
        };
        let bytes = serde_json::to_vec(&record).map_err(io)?;
        #[cfg(windows)]
        let durability: Option<&str> = {
            receipts::write(
                &self.directory,
                &self.directory.join("current.json"),
                &bytes,
            )?;
            None
        };
        #[cfg(not(windows))]
        let durability = {
            let mut temp = tempfile::NamedTempFile::new_in(&self.directory).map_err(io)?;
            temp.write_all(&bytes).map_err(io)?;
            temp.as_file().sync_all().map_err(io)?;
            temp.persist(self.directory.join("current.json"))
                .map_err(io)?;
            // Atomic replacement is the commit point. A later sync error is a committed warning.
            File::open(&self.directory)
                .and_then(|f| f.sync_all())
                .err()
                .map(|_| {
                    "The installation committed, but directory durability could not be confirmed."
                })
        };
        Ok(json!({
            "executable": cadre_fs::paths::strip_verbatim(
                &executable(&self.directory, &installed).to_string_lossy()
            ),
            "version": VERSION,
            "sha256": SHA256,
            "revision": hash(&bytes),
            "durabilityWarning": durability,
            "remembered": false
        }))
    }
}
impl Drop for Install {
    fn drop(&mut self) {
        let mut progress = self.progress.lock().unwrap();
        if progress.as_ref().is_some_and(|(scope, v)| {
            scope == &self.scope
                && v["operationId"].as_str() == Some(self.operation.as_str())
                && !matches!(v["phase"].as_str(), Some("complete" | "stopped"))
        }) {
            *progress = Some((
                self.scope.clone(),
                json!({"operationId":self.operation,"phase":"stopped","message":"Installation was interrupted; inspect current metadata before retrying."}),
            ));
        }
        if self.attach_attempted {
            // The supervisor attempted cleanup. Never recursively remove an uncertain mount.
            if let Some(stage) = self.stage.take() {
                let _ = stage.keep();
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn mount_identity(path: &Path) -> StudioResult<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(path).map_err(io)?;
    if !m.is_dir() || m.file_type().is_symlink() {
        return Err(error("Private mountpoint changed."));
    }
    Ok((m.dev(), m.ino()))
}

#[cfg(target_os = "macos")]
fn disk_device(path: &Path) -> StudioResult<u64> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let m = std::fs::symlink_metadata(path).map_err(io)?;
    if !m.file_type().is_block_device() {
        return Err(error("Owned image disk identity is unavailable."));
    }
    Ok(m.rdev())
}
#[cfg(target_os = "macos")]
fn attached_device(output: &[u8], mount: &Path) -> StudioResult<PathBuf> {
    let text = std::str::from_utf8(output).map_err(io)?;
    let expected = mount
        .to_str()
        .ok_or_else(|| error("Invalid private mount path"))?;
    let mut matches = Vec::new();
    for line in text.lines() {
        let fields: Vec<_> = line.split('\t').map(str::trim).collect();
        if fields.len() == 3 && fields[2] == expected {
            let name = fields[0].strip_prefix("/dev/disk").unwrap_or_default();
            if name.is_empty()
                || name.len() > 40
                || !name.bytes().all(|c| c.is_ascii_digit() || c == b's')
            {
                return Err(error("Invalid attached image disk identity."));
            }
            matches.push(PathBuf::from(fields[0]));
        }
    }
    if matches.len() != 1 {
        return Err(error(
            "Image attach did not establish unique owned disk identity; staging retained.",
        ));
    }
    Ok(matches.remove(0))
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn copy_app(source: &Path, destination: &Path, check: Check<'_>) -> StudioResult<()> {
    use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
    let root = source.canonicalize().map_err(io)?;
    if !std::fs::symlink_metadata(source).map_err(io)?.is_dir() {
        return Err(error(
            "Official image has no expected Blender.app directory.",
        ));
    }
    let mut pending = vec![(source.to_path_buf(), destination.to_path_buf(), 0usize)];
    let mut count = 0usize;
    let mut total = 0u64;
    let mut sync_dirs = Vec::new();
    while let Some((src, dst, depth)) = pending.pop() {
        check()?;
        count += 1;
        if depth > 40 || count > MAX_FILES {
            return Err(error("Official application exceeds its file/depth limit."));
        }
        let meta = std::fs::symlink_metadata(&src).map_err(io)?;
        if meta.file_type().is_symlink() {
            let target = std::fs::read_link(&src).map_err(io)?;
            if target.is_absolute() || !src.canonicalize().is_ok_and(|p| p.starts_with(&root)) {
                return Err(error("Official application contains an escaping symlink."));
            }
            symlink(target, &dst).map_err(io)?;
        } else if meta.is_dir() {
            std::fs::create_dir(&dst).map_err(io)?;
            std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o700)).map_err(io)?;
            sync_dirs.push(dst.clone());
            for entry in std::fs::read_dir(&src).map_err(io)? {
                let entry = entry.map_err(io)?;
                pending.push((entry.path(), dst.join(entry.file_name()), depth + 1));
                if pending.len().saturating_add(count) > MAX_FILES {
                    return Err(error("Official application exceeds its file limit."));
                }
            }
        } else if meta.is_file() {
            if total.saturating_add(meta.len()) > EXPANDED {
                return Err(error("Official application exceeds 2 GiB expanded."));
            }
            let mut input = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
                .open(&src)
                .map_err(io)?;
            let mut output = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&dst)
                .map_err(io)?;
            let mut bytes = [0u8; 65536];
            let mut copied = 0u64;
            loop {
                check()?;
                let n = input.read(&mut bytes).map_err(io)?;
                if n == 0 {
                    break;
                }
                copied += n as u64;
                total += n as u64;
                if total > EXPANDED || copied > meta.len() {
                    return Err(error("Official application grew beyond its copy limit."));
                }
                output.write_all(&bytes[..n]).map_err(io)?;
            }
            if copied != meta.len() {
                return Err(error("Official application was truncated while copying."));
            }
            output
                .set_permissions(std::fs::Permissions::from_mode(
                    if meta.permissions().mode() & 0o111 != 0 {
                        0o700
                    } else {
                        0o600
                    },
                ))
                .map_err(io)?;
            output.sync_all().map_err(io)?;
        } else {
            return Err(error("Official application contains a special file."));
        }
    }
    for dir in sync_dirs.iter().rev() {
        File::open(dir).map_err(io)?.sync_all().map_err(io)?;
    }
    Ok(())
}

#[cfg(windows)]
fn extract_windows_zip(
    archive_path: &Path,
    destination: &Path,
    check: Check<'_>,
) -> StudioResult<()> {
    use std::path::Component;
    let file = File::open(archive_path).map_err(io)?;
    let mut archive = zip::ZipArchive::new(file).map_err(io)?;
    if archive.len() > MAX_FILES {
        return Err(error("Official Blender archive exceeds its file limit."));
    }
    let mut total = 0u64;
    let mut files = 0usize;
    for index in 0..archive.len() {
        check()?;
        let mut entry = archive.by_index(index).map_err(io)?;
        if entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|mode| (mode & 0o170000) == 0o120000)
        {
            return Err(error("Official Blender archive contains a symlink."));
        }
        let enclosed = entry
            .enclosed_name()
            .ok_or_else(|| error("Official Blender archive contains an unsafe path."))?;
        let relative = enclosed
            .strip_prefix(WINDOWS_ZIP_ROOT)
            .map_err(|_| error("Official Blender archive contains an unexpected root entry."))?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        let components: Vec<_> = relative.components().collect();
        if components.len() > 40 {
            return Err(error(
                "Official Blender archive exceeds its directory depth limit.",
            ));
        }
        for component in &components {
            let Component::Normal(name) = component else {
                return Err(error(
                    "Official Blender archive contains an invalid path component.",
                ));
            };
            let text = name
                .to_str()
                .ok_or_else(|| error("Official Blender archive contains a non-UTF-8 entry."))?;
            let stem = text.split('.').next().unwrap_or(text);
            let reserved = [
                "CON", "PRN", "AUX", "NUL", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6",
                "COM7", "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2", "LPT3",
                "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
            ]
            .iter()
            .any(|name| stem.eq_ignore_ascii_case(name));
            if text.is_empty()
                || text.contains(':')
                || text.contains('\0')
                || text.ends_with('.')
                || text.ends_with(' ')
                || reserved
            {
                return Err(error(
                    "Official Blender archive contains an invalid Windows filename.",
                ));
            }
        }
        files += 1;
        if files > MAX_FILES {
            return Err(error("Official Blender archive exceeds its file limit."));
        }
        let target = destination.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(io)?;
            let id = cadre_daemon_support::win_fs::physical_identity(&target).map_err(io)?;
            if !id.is_dir {
                return Err(error("Official Blender archive target is not a directory."));
            }
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(io)?;
        let mut buf = [0u8; 65536];
        loop {
            check()?;
            let n = entry.read(&mut buf).map_err(io)?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > EXPANDED {
                return Err(error("Official Blender archive exceeds 2 GiB expanded."));
            }
            output.write_all(&buf[..n]).map_err(io)?;
        }
        output.sync_all().map_err(io)?;
    }
    let exe = destination.join("blender.exe");
    let id = cadre_daemon_support::win_fs::physical_identity(&exe)
        .map_err(|_| error("Official Blender archive did not contain blender.exe."))?;
    if id.is_dir {
        return Err(error(
            "Official Blender archive blender.exe is not a regular file.",
        ));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::{symlink, PermissionsExt},
        sync::atomic::{AtomicU64, Ordering},
    };
    fn params(revision: Value) -> Value {
        json!({"release":release(),"expectedInstall":revision,"operationId":uuid::Uuid::new_v4().to_string()})
    }
    fn fake_candidate(install: &mut Install, version: &str) {
        let program = install.program();
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(
            &program,
            format!("#!/bin/sh\nprintf 'Blender {version}\\n'\n"),
        )
        .unwrap();
        std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    #[test]
    fn info_does_not_allocate_and_admission_consumes_exact_revision_durably_across_restart() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let store = Toolchains::new(state.clone());
        assert!(store.info("one", None).unwrap()["revision"].is_null());
        assert!(!state.exists());
        let install = store.begin(&params(Value::Null), "one").unwrap();
        assert!(
            store.begin(&params(Value::Null), "two").is_err(),
            "second process lease must not borrow first confirmation"
        );
        let consumed = store.info("one", None).unwrap()["revision"].clone();
        assert!(consumed.is_string());
        drop(install);
        let restarted = Toolchains::new(state);
        assert_eq!(restarted.info("one", None).unwrap()["revision"], consumed);
        assert!(restarted.begin(&params(Value::Null), "one").is_err());
        drop(restarted.begin(&params(consumed), "one").unwrap());
    }
    #[cfg(unix)]
    #[test]
    fn dropping_an_install_unlocks_even_if_a_duplicate_descriptor_remains_open() {
        let root = tempfile::tempdir().unwrap();
        let store = Toolchains::new(root.path().join("state"));
        let install = store.begin(&params(Value::Null), "one").unwrap();
        let directory = install.directory.clone();
        // Like a descriptor inherited by fork, this keeps the open file description alive.
        let inherited = install._lock.0.try_clone().unwrap();

        assert!(lock_busy(&directory).unwrap());
        drop(install);
        assert!(!lock_busy(&directory).unwrap());
        drop(inherited);
    }
    #[test]
    fn discovery_accepts_a_trusted_state_parent_alias_but_keeps_the_private_boundary() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("real-state");
        let store = Toolchains::new(state.clone());
        let mut install = store.begin(&params(Value::Null), "one").unwrap();
        fake_candidate(&mut install, VERSION);
        install.checked = true;
        let published = install.publish(&|| Ok(())).unwrap();
        let alias = root.path().join("state-alias");
        symlink(&state, &alias).unwrap();
        assert_eq!(
            candidate(&alias).unwrap(),
            Some(PathBuf::from(published["executable"].as_str().unwrap()))
        );
        let program = PathBuf::from(published["executable"].as_str().unwrap());
        std::fs::remove_file(&program).unwrap();
        symlink("/bin/sh", &program).unwrap();
        assert!(candidate(&alias).unwrap().is_none());
    }
    #[test]
    fn progress_requires_exact_scope_and_operation_and_never_borrows_a_successor() {
        let root = tempfile::tempdir().unwrap();
        let store = Toolchains::new(root.path().join("state"));
        let first_params = params(Value::Null);
        let first = store.begin(&first_params, "one").unwrap();
        let op1 = first_params["operationId"].as_str().unwrap();
        assert_eq!(
            store.info("one", Some(op1)).unwrap()["progress"]["phase"],
            "starting"
        );
        assert!(store.info("one", None).unwrap()["progress"].is_null());
        assert!(store.info("other", Some(op1)).unwrap()["progress"].is_null());
        first.finish(&Err(error("cancelled")));
        drop(first);
        let revision = store.info("one", None).unwrap()["revision"].clone();
        let second_params = params(revision);
        let second = store.begin(&second_params, "one").unwrap();
        assert!(store.info("one", Some(op1)).unwrap()["progress"].is_null());
        assert_eq!(
            store
                .info("one", second_params["operationId"].as_str())
                .unwrap()["progress"]["phase"],
            "starting"
        );
        drop(second);
    }
    #[test]
    fn copy_bounds_refuse_deep_or_oversized_app_before_reading_large_contents() {
        let root = tempfile::tempdir().unwrap();
        let deep = root.path().join("deep.app");
        let mut dir = deep.clone();
        for _ in 0..42 {
            std::fs::create_dir(&dir).unwrap();
            dir = dir.join("nested");
        }
        assert!(
            copy_app(&deep, &root.path().join("copied-deep"), &|| Ok(()))
                .unwrap_err()
                .message
                .contains("depth")
        );
        let big = root.path().join("big.app");
        std::fs::create_dir(&big).unwrap();
        File::create(big.join("sparse"))
            .unwrap()
            .set_len(EXPANDED + 1)
            .unwrap();
        assert!(copy_app(&big, &root.path().join("copied-big"), &|| Ok(()))
            .unwrap_err()
            .message
            .contains("2 GiB"));
    }
    #[test]
    fn unconfirmed_release_unchecked_candidate_and_escaping_private_metadata_are_refused() {
        let root = tempfile::tempdir().unwrap();
        let store = Toolchains::new(root.path().join("state"));
        let mut wrong = params(Value::Null);
        wrong["release"]["url"] = json!("https://evil.invalid/install.dmg");
        assert!(store.begin(&wrong, "one").is_err());
        let mut job = store.begin(&params(Value::Null), "one").unwrap();
        fake_candidate(&mut job, VERSION);
        assert!(job.publish(&|| Ok(())).is_err());
        assert!(candidate(&root.path().join("state")).unwrap().is_none());
        drop(job);
        let metadata = store.directory.join("current.json");
        std::fs::remove_file(&metadata).unwrap();
        symlink(root.path().join("external.json"), &metadata).unwrap();
        assert!(store.info("one", None).is_err());
    }
    #[test]
    fn cancellation_before_pointer_commit_preserves_old_install_and_remembered_choice() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let store = Toolchains::new(state.clone());
        let old_engine = root.path().join("Blender");
        std::fs::write(&old_engine, b"not run").unwrap();
        let programs = super::super::programs::Programs::new(state.clone());
        let choice = programs
            .select(
                &json!({"expectedChoice":null}),
                &old_engine,
                "Blender 4.5.3",
            )
            .unwrap();
        let mut first = store.begin(&params(Value::Null), "one").unwrap();
        fake_candidate(&mut first, VERSION);
        first.checked = true;
        let installed = first.publish(&|| Ok(())).unwrap();
        first.finish(&Ok(installed.clone()));
        drop(first);
        let old_path = PathBuf::from(installed["executable"].as_str().unwrap());
        assert!(old_path.is_file());
        let revision = store.info("one", None).unwrap()["revision"].clone();
        let mut second = store.begin(&params(revision), "one").unwrap();
        fake_candidate(&mut second, VERSION);
        second.checked = true;
        let calls = AtomicU64::new(0);
        assert!(second
            .publish(&|| if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(())
            } else {
                Err(error("custody revoked"))
            })
            .is_err());
        drop(second);
        assert_eq!(candidate(&state).unwrap(), Some(old_path));
        assert_eq!(programs.discover().unwrap()["selected"], choice["selected"]);
        assert_eq!(programs.discover().unwrap()["revision"], choice["revision"]);
        let revision = store.info("one", None).unwrap()["revision"].clone();
        assert!(
            store.begin(&params(revision), "one").is_err(),
            "retained install cap must not delete old executables"
        );
    }
    #[tokio::test]
    async fn exact_version_probe_refuses_wrong_program_without_publishing() {
        let root = tempfile::tempdir().unwrap();
        let store = Toolchains::new(root.path().join("state"));
        let mut job = store.begin(&params(Value::Null), "one").unwrap();
        fake_candidate(&mut job, "5.2.0");
        assert!(job.probe(&|| Ok(())).await.is_err());
        assert!(job.publish(&|| Ok(())).is_err());
        assert!(store.info("one", None).unwrap()["installed"].is_null());
    }
    #[test]
    fn app_copy_preserves_contained_links_and_exec_bits_but_refuses_escapes_special_files_and_cancel(
    ) {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("Blender.app");
        std::fs::create_dir(&app).unwrap();
        std::fs::write(app.join("program"), b"bytes").unwrap();
        std::fs::set_permissions(app.join("program"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        symlink("program", app.join("link")).unwrap();
        let copied = root.path().join("copied");
        copy_app(&app, &copied, &|| Ok(())).unwrap();
        assert_eq!(std::fs::read(copied.join("link")).unwrap(), b"bytes");
        assert_ne!(
            std::fs::metadata(copied.join("program"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        symlink("../outside", app.join("escape")).unwrap();
        std::fs::write(root.path().join("outside"), b"outside").unwrap();
        assert!(copy_app(&app, &root.path().join("bad"), &|| Ok(())).is_err());
        std::fs::remove_file(app.join("escape")).unwrap();
        let socket = std::os::unix::net::UnixListener::bind(app.join("special")).unwrap();
        assert!(copy_app(&app, &root.path().join("special-copy"), &|| Ok(())).is_err());
        drop(socket);
        std::fs::remove_file(app.join("special")).unwrap();
        assert!(
            copy_app(&app, &root.path().join("cancelled"), &|| Err(error(
                "cancelled"
            )))
            .is_err()
        );
        assert!(!root.path().join("cancelled").exists());
    }
    #[test]
    fn interrupted_staging_survives_restart_and_is_never_automatically_replayed_or_deleted() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let store = Toolchains::new(state.clone());
        let mut job = store.begin(&params(Value::Null), "one").unwrap();
        let stage = job.stage().to_path_buf();
        job.attach_attempted = true;
        drop(job);
        assert!(stage.is_dir());
        let restarted = Toolchains::new(state);
        let info = restarted.info("one", None).unwrap();
        assert_eq!(info["interrupted"], true);
        assert!(restarted
            .begin(&params(info["revision"].clone()), "one")
            .is_err());
        assert!(stage.is_dir());
    }
    #[test]
    fn corrupt_download_never_reaches_mount_or_publication() {
        let root = tempfile::tempdir().unwrap();
        let store = Toolchains::new(root.path().join("state"));
        let mut job = store.begin(&params(Value::Null), "one").unwrap();
        let file = File::create(job.stage().join("official.dmg")).unwrap();
        file.set_len(BYTES).unwrap();
        drop(file);
        assert!(job.verify_download(&|| Ok(())).is_err());
        assert!(!job.stage().join("operation.json").exists());
        assert!(!job.attach_attempted);
        assert!(job.publish(&|| Ok(())).is_err());
        assert!(store.info("one", None).unwrap()["installed"].is_null());
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn attach_output_requires_the_unique_exact_owned_mountpoint_and_device() {
        let mount = Path::new("/private/staging/mount");
        assert_eq!(attached_device(b"/dev/disk9          \tGUID_partition_scheme          \t\n/dev/disk9s1        \tApple_HFS                      \t/private/staging/mount\n", mount).unwrap(), PathBuf::from("/dev/disk9s1"));
        for output in ["/dev/disk9s1\tApple_HFS\t/other/mount\n", "/dev/not-a-disk\tApple_HFS\t/private/staging/mount\n", "/dev/disk9s1\tApple_HFS\t/private/staging/mount\n/dev/disk8s1\tApple_HFS\t/private/staging/mount\n"] {
            assert!(attached_device(output.as_bytes(), mount).is_err());
        }
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn uncertain_or_replaced_mount_is_retained_without_attempting_to_detach_it() {
        let root = tempfile::tempdir().unwrap();
        let store = Toolchains::new(root.path().join("state"));
        let mut job = store.begin(&params(Value::Null), "one").unwrap();
        std::fs::create_dir(job.mount()).unwrap();
        (job.mount_device, job.mount_inode) = mount_identity(&job.mount()).unwrap();
        job.attach_attempted = true;
        assert!(job
            .detach()
            .await
            .unwrap_err()
            .message
            .contains("ownership was uncertain"));
        // A replacement identity must refuse before looking up or invoking hdiutil for a disk.
        job.mounted = Some((PathBuf::from("/dev/disk999999s1"), job.mount_device + 1, 2));
        assert!(job
            .detach()
            .await
            .unwrap_err()
            .message
            .contains("mount changed"));
        let stage = job.stage().to_path_buf();
        drop(job);
        assert!(stage.is_dir());
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "Explicit official DMG proof; set CADRE_TEST_BLENDER_INSTALL_DMG to the pinned official5.2.1 arm64 image"]
    async fn official_image_private_copy_probe_detach_and_publication() {
        let image = PathBuf::from(
            std::env::var("CADRE_TEST_BLENDER_INSTALL_DMG").expect("set pinned official DMG path"),
        );
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let store = Toolchains::new(state.clone());
        let mut job = store.begin(&params(Value::Null), "official").unwrap();
        std::fs::copy(image, job.stage().join("official.dmg")).unwrap();
        job.verify_download(&|| Ok(())).unwrap();
        let result = async {
            job.mount_copy(Arc::new(|| Ok(()))).await?;
            job.probe(&|| Ok(())).await
        }
        .await;
        let cleanup = job.detach().await;
        result.unwrap();
        cleanup.unwrap();
        let published = job.publish(&|| Ok(())).unwrap();
        job.finish(&Ok(published.clone()));
        let program = PathBuf::from(published["executable"].as_str().unwrap());
        assert!(program.is_file());
        assert_eq!(published["version"], VERSION);
        assert_eq!(published["sha256"], SHA256);
        let mount = job.mount();
        assert_eq!(
            mount_identity(&mount).unwrap(),
            (job.mount_device, job.mount_inode)
        );
        drop(job);
        assert!(!mount.exists());
        assert_eq!(candidate(&state).unwrap(), Some(program));
        assert!(super::super::programs::Programs::new(state)
            .discover()
            .unwrap()["selected"]
            .is_null());
        eprintln!("Official Blender {VERSION} private install, exact digest {SHA256}, probe, detach and publication verified; temporary state removed after test.");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    fn build_zip(entries: &[(&str, &[u8], Option<u32>)]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("official.zip");
        let file = File::create(&path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        for (name, bytes, mode) in entries {
            let mut opts = zip::write::SimpleFileOptions::default();
            if let Some(m) = mode {
                opts = opts.unix_permissions(*m);
            }
            writer.start_file(*name, opts).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
        (dir, path)
    }

    #[test]
    fn windows_installer_reports_supported_and_extracts_valid_zip_safely() {
        let dir = tempfile::tempdir().unwrap();
        let store = Toolchains::new(dir.path().join("state"));
        let info = store.info("owner", None).unwrap();
        assert_eq!(info["supported"], json!(cfg!(target_arch = "x86_64")));
        assert_eq!(info["release"]["sha256"], json!(SHA256));
        assert_eq!(info["release"]["downloadBytes"], json!(BYTES));

        let (_zdir, good_zip) = build_zip(&[
            ("blender-5.2.1-windows-x64/blender.exe", b"MZ-test", None),
            ("blender-5.2.1-windows-x64/5.2/readme.txt", b"ok", None),
        ]);
        let dst = dir.path().join("good");
        std::fs::create_dir(&dst).unwrap();
        extract_windows_zip(&good_zip, &dst, &|| Ok(())).unwrap();
        assert_eq!(std::fs::read(dst.join("blender.exe")).unwrap(), b"MZ-test");
        assert_eq!(std::fs::read(dst.join("5.2/readme.txt")).unwrap(), b"ok");

        // Reject zip-slip, unexpected root, symlinks, duplicate entries, and missing blender.exe.
        for bad_entries in [
            vec![(
                "blender-5.2.1-windows-x64/../escape.exe",
                b"x".as_slice(),
                None,
            )],
            vec![("other-root/blender.exe", b"x".as_slice(), None)],
            vec![(
                "blender-5.2.1-windows-x64/link",
                b"target".as_slice(),
                Some(0o120777),
            )],
            vec![(
                "blender-5.2.1-windows-x64/NUL.txt",
                b"device".as_slice(),
                None,
            )],
            vec![(
                "blender-5.2.1-windows-x64/readme.txt",
                b"no-exe".as_slice(),
                None,
            )],
        ] {
            let (_bdir, bad_zip) = build_zip(&bad_entries);
            let bad_dst = tempfile::tempdir().unwrap();
            assert!(extract_windows_zip(&bad_zip, bad_dst.path(), &|| Ok(())).is_err());
        }
    }
}
