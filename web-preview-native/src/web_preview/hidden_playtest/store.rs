use super::*;
use crate::web_preview::Capture;
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc, Mutex},
};
use uuid::Uuid;
type Result<T> = std::result::Result<T, String>;
const MAX_RECEIPTS: usize = 64;
const MAX_SOURCES: usize = 4;
const MAX_SOURCE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_FRAME: usize = 2 * 1024 * 1024;
const MAX_FRAMES: usize = 8;

/// Cloneable native reader. Callers must enforce current project/session grants
/// before exposing a receipt or bytes. There is intentionally no plugin-write API.
#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    local: Arc<Mutex<()>>,
}
impl Store {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            root: config_dir.join("hidden-playtests"),
            local: Arc::new(Mutex::new(())),
        }
    }
    pub(super) fn postbuild_enabled(&self, root: &str) -> Result<bool> {
        let _guard = self.lock()?;
        let path = self
            .root
            .join(format!("postbuild-{}.json", hex(root.as_bytes())));
        if !path.exists() {
            return Ok(false);
        }
        serde_json::from_slice(&read_bounded(&path, 16)?).map_err(err)
    }
    pub(super) fn set_postbuild(&self, root: &str, enabled: bool) -> Result<()> {
        let _guard = self.lock()?;
        let path = self
            .root
            .join(format!("postbuild-{}.json", hex(root.as_bytes())));
        let mut temporary = tempfile::NamedTempFile::new_in(&self.root).map_err(err)?;
        temporary
            .write_all(if enabled { b"true" } else { b"false" })
            .map_err(err)?;
        temporary.persist(path).map_err(err)?;
        Ok(())
    }
    fn lock(&self) -> Result<(std::sync::MutexGuard<'_, ()>, File)> {
        let local = self
            .local
            .lock()
            .map_err(|_| "Receipt store lock failed.")?;
        private_dir(&self.root)?;
        for child in ["receipts", "sources", "frames", "custody"] {
            private_dir(&self.root.join(child))?;
        }
        let file = private_open(&self.root.join("store.lock"), true)?;
        file.lock().map_err(err)?;
        Ok((local, file))
    }
    pub fn hidden_receipts(&self) -> Result<Vec<HiddenReceipt>> {
        let _guard = self.lock()?;
        self.prune()?;
        let mut out = self.read_all()?;
        out.sort_by_key(|r| std::cmp::Reverse(r.started_at));
        Ok(out)
    }
    pub fn hidden_receipt(&self, id: Uuid) -> Result<HiddenReceipt> {
        let _guard = self.lock()?;
        self.read_receipt(id)
    }
    pub fn hidden_frame(&self, receipt_id: Uuid, frame_id: Uuid) -> Result<Vec<u8>> {
        let _guard = self.lock()?;
        let receipt = self.read_receipt(receipt_id)?;
        let frame = receipt
            .frames
            .iter()
            .find(|f| f.id == frame_id)
            .ok_or("This frame is unavailable.")?;
        let bytes = read_bounded(
            &self.root.join("frames").join(format!("{frame_id}.png")),
            MAX_FRAME,
        )?;
        let (width, height) = validate_png(&bytes)?;
        if bytes.len() != frame.bytes
            || hex(&bytes) != frame.sha256
            || width != frame.width
            || height != frame.height
        {
            return Err("Frame integrity check failed.".into());
        }
        Ok(bytes)
    }
    /// Reopens exactly retained bytes and verifies the full content identity.
    /// Expiry/corruption fails; never substitutes the live project folder.
    pub fn hidden_playable(&self, receipt_id: Uuid) -> Result<Capture> {
        let _guard = self.lock()?;
        let receipt = self.read_receipt(receipt_id)?;
        let path = self
            .root
            .join("sources")
            .join(receipt.source.artifact_id.to_string());
        let file = private_open_directory(&path)?;
        let check = crate::web_preview::snapshot::confined_entry_check(&file).map_err(err)?;
        let mut capture = Capture::create(
            &file,
            ".",
            &receipt.source.entry,
            &AtomicBool::new(false),
            &check,
        )
        .map_err(err)?;
        if capture.info().revision != receipt.source.revision
            || capture.info().bytes != receipt.source.bytes
        {
            return Err("The retained source expired or failed its integrity check.".into());
        }
        capture.info.directory = receipt.source.directory;
        Ok(capture)
    }
    pub(super) fn create(&self, receipt: &HiddenReceipt, capture: &Capture) -> Result<()> {
        let _guard = self.lock()?;
        let path = self
            .root
            .join("sources")
            .join(receipt.source.artifact_id.to_string());
        let temporary = tempfile::Builder::new()
            .prefix("capture-")
            .tempdir_in(self.root.join("sources"))
            .map_err(err)?;
        // Public names were validated by the no-follow native capture. The
        // destination is a new UUID under a private daemon state directory.
        for (name, asset) in &capture.assets {
            let destination = temporary.path().join(name);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).map_err(err)?;
            }
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            let mut output = opts.open(destination).map_err(err)?;
            let copied =
                std::io::copy(&mut capture.open(asset).map_err(err)?, &mut output).map_err(err)?;
            if copied != asset.bytes {
                return Err("Source capture changed.".into());
            }
        }
        fs::rename(temporary.path(), &path).map_err(err)?;
        if let Err(error) = self.write_receipt(receipt) {
            let _ = fs::remove_dir_all(&path);
            return Err(error);
        }
        self.prune()
    }
    pub(super) fn update(&self, receipt: &HiddenReceipt) -> Result<()> {
        let _guard = self.lock()?;
        self.write_receipt(receipt)?;
        self.prune()
    }
    pub(super) fn frame(
        &self,
        receipt: &mut HiddenReceipt,
        bytes: &[u8],
        action_index: usize,
    ) -> Result<()> {
        let (width, height) = validate_png(bytes)?;
        let _guard = self.lock()?;
        let id = Uuid::new_v4();
        let path = self.root.join("frames").join(format!("{id}.png"));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        let mut file = opts.open(&path).map_err(err)?;
        if let Err(error) = file.write_all(bytes) {
            let _ = fs::remove_file(&path);
            return Err(err(error));
        }
        let mut next = receipt.clone();
        next.frames.push(HiddenFrame {
            id,
            sha256: hex(bytes),
            bytes: bytes.len(),
            width,
            height,
            captured_at: now(),
            action_index,
        });
        next.latest_frame = Some(id);
        let removed = if next.frames.len() > MAX_FRAMES {
            Some(next.frames.remove(0))
        } else {
            None
        };
        if let Err(error) = self.write_receipt(&next) {
            let _ = fs::remove_file(path);
            return Err(error);
        }
        *receipt = next;
        if let Some(removed) = removed {
            let _ = fs::remove_file(self.root.join("frames").join(format!("{}.png", removed.id)));
        }
        Ok(())
    }
    pub(super) fn helper_assets(
        &self,
        receipt: &HiddenReceipt,
        capture: &Capture,
    ) -> Result<Vec<serde_json::Value>> {
        let _guard = self.lock()?;
        let source = self
            .root
            .join("sources")
            .join(receipt.source.artifact_id.to_string());
        Ok(capture.assets.iter().map(|(name,asset)| serde_json::json!({"name":name,"slot":source.join(name),"bytes":asset.bytes})).collect())
    }
    pub(super) fn custody(&self, id: Uuid) -> Result<File> {
        let _guard = self.lock()?;
        let file = private_open(&self.root.join("custody").join(format!("{id}.lock")), true)?;
        file.try_lock().map_err(err)?;
        Ok(file)
    }
    fn live(&self, id: Uuid) -> Result<bool> {
        let path = self.root.join("custody").join(format!("{id}.lock"));
        if !path.exists() {
            return Ok(false);
        }
        let file = private_open(&path, false)?;
        match file.try_lock() {
            Ok(()) => Ok(false),
            Err(std::fs::TryLockError::WouldBlock) => Ok(true),
            Err(error) => Err(err(error)),
        }
    }

    fn read_receipt(&self, id: Uuid) -> Result<HiddenReceipt> {
        let bytes = read_bounded(
            &self.root.join("receipts").join(format!("{id}.json")),
            2 * 1024 * 1024,
        )?;
        let receipt: HiddenReceipt = serde_json::from_slice(&bytes).map_err(err)?;
        if receipt.id != id
            || receipt.frames.len() > MAX_FRAMES
            || receipt.actions.len() > 2048
            || receipt.observations.len() > 512
        {
            return Err("Invalid native receipt.".into());
        }
        Ok(receipt)
    }
    fn read_all(&self) -> Result<Vec<HiddenReceipt>> {
        let mut out = Vec::new();
        for (index, entry) in fs::read_dir(self.root.join("receipts"))
            .map_err(err)?
            .enumerate()
        {
            if index >= 4096 {
                return Err("Native receipt directory exceeds its recovery budget.".into());
            }
            let path = entry.map_err(err)?.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            out.push(self.read_receipt(id)?);
        }
        Ok(out)
    }
    fn write_receipt(&self, receipt: &HiddenReceipt) -> Result<()> {
        let bytes = serde_json::to_vec(receipt).map_err(err)?;
        if bytes.len() > 2 * 1024 * 1024
            || receipt.actions.len() > 2048
            || receipt.observations.len() > 512
        {
            return Err("Native receipt exceeds its budget.".into());
        }
        let path = self
            .root
            .join("receipts")
            .join(format!("{}.json", receipt.id));
        let mut tmp = tempfile::NamedTempFile::new_in(self.root.join("receipts")).map_err(err)?;
        tmp.write_all(&bytes).map_err(err)?;
        tmp.as_file().sync_all().map_err(err)?;
        tmp.persist(path).map_err(err)?;
        Ok(())
    }
    fn prune(&self) -> Result<()> {
        let mut all = self.read_all()?;
        all.sort_by_key(|r| std::cmp::Reverse(r.started_at));
        let mut active = std::collections::HashSet::new();
        let mut retained = std::collections::HashSet::new();
        let mut bytes = 0u64;
        for receipt in &mut all {
            if matches!(receipt.state.as_str(), "queued" | "running") {
                if self.live(receipt.id)? {
                    active.insert(receipt.id);
                    if retained.insert(receipt.source.artifact_id) {
                        bytes = bytes.saturating_add(receipt.source.bytes);
                    }
                } else {
                    receipt.state = "interrupted".into();
                    receipt.finished_at = Some(now());
                    receipt.error =
                        Some("The native browser supervisor stopped before completion.".into());
                    self.write_receipt(receipt)?;
                }
            }
        }
        for (i, r) in all.iter().enumerate() {
            let source = self
                .root
                .join("sources")
                .join(r.source.artifact_id.to_string());
            if source.exists() && !retained.contains(&r.source.artifact_id) {
                if retained.len() < MAX_SOURCES
                    && bytes.saturating_add(r.source.bytes) <= MAX_SOURCE_BYTES
                {
                    retained.insert(r.source.artifact_id);
                    bytes += r.source.bytes;
                } else {
                    fs::remove_dir_all(source).map_err(err)?;
                }
            }
            if i >= MAX_RECEIPTS && !active.contains(&r.id) {
                for frame in &r.frames {
                    let _ =
                        fs::remove_file(self.root.join("frames").join(format!("{}.png", frame.id)));
                }
                fs::remove_file(self.root.join("receipts").join(format!("{}.json", r.id)))
                    .map_err(err)?;
                let _ = fs::remove_file(self.root.join("custody").join(format!("{}.lock", r.id)));
            }
        }
        let frame_ids: std::collections::HashSet<_> = all
            .iter()
            .flat_map(|r| r.frames.iter().map(|f| format!("{}.png", f.id)))
            .collect();
        for entry in fs::read_dir(self.root.join("frames")).map_err(err)? {
            let entry = entry.map_err(err)?;
            if entry.path().extension().is_some_and(|ext| ext == "png")
                && !frame_ids.contains(&entry.file_name().to_string_lossy().into_owned())
            {
                fs::remove_file(entry.path()).map_err(err)?;
            }
        }
        // Recover artifacts left between an atomic source rename and receipt commit.
        let source_ids: std::collections::HashSet<_> = all
            .iter()
            .map(|r| r.source.artifact_id.to_string())
            .collect();
        for entry in fs::read_dir(self.root.join("sources")).map_err(err)? {
            let entry = entry.map_err(err)?;
            if !source_ids.contains(&entry.file_name().to_string_lossy().into_owned()) {
                fs::remove_dir_all(entry.path()).map_err(err)?;
            }
        }
        Ok(())
    }
}
pub(super) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
pub(super) fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
pub(super) fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}
pub(super) fn private_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        match fs::DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(err(e)),
        }
        let meta = fs::symlink_metadata(path).map_err(err)?;
        if !meta.is_dir()
            || meta.uid() != rustix::process::geteuid().as_raw()
            || meta.mode() & 0o077 != 0
        {
            return Err("Native state requires a private owner directory.".into());
        }
    }
    #[cfg(windows)]
    {
        match fs::DirBuilder::new().create(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(err(e)),
        }
        let dir = cadre_daemon_support::win_fs::open_dir_handle(path).map_err(err)?;
        let final_path = cadre_daemon_support::win_fs::final_path(&dir).map_err(err)?;
        cadre_daemon_support::owner_only::apply_owner_only_acl(&final_path)?;
    }
    Ok(())
}
fn private_open_directory(path: &Path) -> Result<File> {
    crate::web_preview::fs_ops::open_dir_nofollow(path).map_err(err)
}
pub(super) fn private_open(path: &Path, create: bool) -> Result<File> {
    #[cfg(unix)]
    {
        let file = OpenOptions::new()
            .read(true)
            .write(create)
            .create(create)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(err)?;
        let meta = file.metadata().map_err(err)?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != rustix::process::geteuid().as_raw()
            || meta.mode() & 0o077 != 0
        {
            return Err("Invalid native private file.".into());
        }
        Ok(file)
    }
    #[cfg(windows)]
    {
        let parent = path.parent().ok_or("Invalid native private file path.")?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Invalid native private file name.")?;
        let file =
            cadre_daemon_support::win_fs::open_private_file(parent, name, create).map_err(err)?;
        let id = cadre_daemon_support::win_fs::handle_identity(&file).map_err(err)?;
        if id.is_dir || id.is_reparse_point || id.links != 1 {
            return Err("Invalid native private file.".into());
        }
        Ok(file)
    }
}
fn read_bounded(path: &Path, max: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    private_open(path, false)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if bytes.len() > max {
        return Err("Native artifact exceeds its byte budget.".into());
    }
    Ok(bytes)
}
fn validate_png(bytes: &[u8]) -> Result<(u32, u32)> {
    if bytes.len() > MAX_FRAME {
        return Err("PNG exceeds 2 MiB.".into());
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_limits(png::Limits {
        bytes: 4 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().map_err(err)?;
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    if width != 844 || height != 390 {
        return Err("PNG has unexpected dimensions.".into());
    }
    let mut output = vec![0; reader.output_buffer_size().ok_or("PNG size unavailable.")?];
    reader.next_frame(&mut output).map_err(err)?;
    Ok((width, height))
}

/// Kernel locks are scoped to the browser supervisor's lifetime and shared by
/// every same-user daemon, even when their config directories differ.
pub(super) struct Quota {
    _workspace: File,
    _slot: File,
    receipt: Option<File>,
}
impl Quota {
    pub fn bind(&mut self, store: &Store, id: Uuid) -> Result<()> {
        self.receipt = Some(store.custody(id)?);
        Ok(())
    }
    pub fn inherit(&self, command: &mut tokio::process::Command) -> Result<()> {
        let mut files = vec![&self._workspace, &self._slot];
        files.extend(self.receipt.iter());
        cadre_process::inherit_custody_files(command, &files).map_err(err)
    }
    pub fn acquire(root: &str) -> Result<Self> {
        #[cfg(unix)]
        let base = PathBuf::from("/private/tmp").join(format!(
            "cadre-hidden-playtests-{}",
            rustix::process::geteuid().as_raw()
        ));
        #[cfg(windows)]
        let base = std::env::temp_dir().join("cadre-hidden-playtests");
        private_dir(&base)?;
        let workspace = private_open(
            &base.join(format!("workspace-{}.lock", hex(root.as_bytes()))),
            true,
        )?;
        workspace
            .try_lock()
            .map_err(|_| "Another daemon is checking this workspace.".to_string())?;
        for slot in 0..2 {
            let file = private_open(&base.join(format!("slot-{slot}.lock")), true)?;
            if file.try_lock().is_ok() {
                return Ok(Self {
                    _workspace: workspace,
                    _slot: file,
                    receipt: None,
                });
            }
        }
        Err("Two hidden game checks are already running on this machine.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn quota_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
        LOCK.get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap()
    }
    fn fixture(base: &Path) -> (Store, HiddenReceipt, Capture) {
        let project = base.join("project");
        fs::create_dir_all(project.join("dist")).unwrap();
        fs::write(project.join("dist/index.html"), "<canvas></canvas>").unwrap();
        let file = crate::web_preview::fs_ops::open_dir_nofollow(&project).unwrap();
        let capture = Capture::create(
            &file,
            "dist",
            "index.html",
            &AtomicBool::new(false),
            &|_| Ok(()),
        )
        .unwrap();
        let info = capture.info();
        let receipt = HiddenReceipt {
            id: Uuid::new_v4(),
            scope: HiddenScope {
                project_root: project.to_string_lossy().into_owned(),
                owner_id: "local-owner".into(),
                machine_id: "local".into(),
                session_id: Some("native-worker-session".into()),
            },
            source: HiddenSource {
                artifact_id: Uuid::new_v4(),
                origin_root: project.to_string_lossy().into_owned(),
                exact_build: None,
                revision: info.revision.clone(),
                git_commit: None,
                observed_head: None,
                directory: project.join("dist").to_string_lossy().into_owned(),
                entry: "index.html".into(),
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
        (Store::new(base), receipt, capture)
    }
    fn png() -> Vec<u8> {
        let mut bytes = vec![];
        {
            let mut encoder = png::Encoder::new(&mut bytes, 844, 390);
            encoder.set_color(png::ColorType::Rgba);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&vec![0; 844 * 390 * 4]).unwrap();
        }
        bytes
    }
    #[test]
    fn retained_source_survives_live_changes_and_restart_and_refuses_tampering() {
        let temp = tempfile::tempdir().unwrap();
        let (store, receipt, capture) = fixture(temp.path());
        store.create(&receipt, &capture).unwrap();
        fs::write(
            Path::new(&receipt.scope.project_root).join("dist/index.html"),
            "changed live game",
        )
        .unwrap();
        let restarted = Store::new(temp.path());
        assert_eq!(
            restarted
                .hidden_playable(receipt.id)
                .unwrap()
                .info()
                .revision,
            receipt.source.revision
        );
        let source = store
            .root
            .join("sources")
            .join(receipt.source.artifact_id.to_string())
            .join("index.html");
        fs::write(source, "tampered retained game").unwrap();
        assert!(restarted.hidden_playable(receipt.id).is_err());
        assert_eq!(
            restarted
                .hidden_receipt(receipt.id)
                .unwrap()
                .scope
                .session_id
                .as_deref(),
            Some("native-worker-session")
        );
    }
    #[test]
    fn png_bytes_bind_to_action_and_receipt_and_corruption_or_forgery_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let (store, mut receipt, capture) = fixture(temp.path());
        store.create(&receipt, &capture).unwrap();
        let bytes = png();
        store.frame(&mut receipt, &bytes, 12).unwrap();
        let frame = receipt.frames[0].clone();
        assert_eq!(store.hidden_frame(receipt.id, frame.id).unwrap(), bytes);
        assert_eq!(frame.action_index, 12);
        assert!(store.hidden_frame(Uuid::new_v4(), frame.id).is_err());
        fs::write(
            store.root.join("frames").join(format!("{}.png", frame.id)),
            b"fake image",
        )
        .unwrap();
        assert!(store.hidden_frame(receipt.id, frame.id).is_err());
        assert!(store.frame(&mut receipt, b"not PNG", 1).is_err());
    }
    #[test]
    fn only_eight_frames_retained_and_cancelled_receipts_preserve_prior_completed_report() {
        let temp = tempfile::tempdir().unwrap();
        let (store, mut receipt, capture) = fixture(temp.path());
        store.create(&receipt, &capture).unwrap();
        let bytes = png();
        for i in 0..10 {
            store.frame(&mut receipt, &bytes, i).unwrap();
        }
        assert_eq!(receipt.frames.len(), 8);
        assert_eq!(receipt.frames[0].action_index, 2);
        assert_eq!(fs::read_dir(store.root.join("frames")).unwrap().count(), 8);
        receipt.state = "completed".into();
        receipt.report = Some(json!({"complete":true}));
        store.update(&receipt).unwrap();
        let mut cancelled = receipt.clone();
        cancelled.id = Uuid::new_v4();
        cancelled.state = "cancelled".into();
        cancelled.report = None;
        cancelled.frames.clear();
        store.update(&cancelled).unwrap();
        assert!(store.hidden_receipt(receipt.id).unwrap().report.is_some());
        assert!(store.hidden_receipt(cancelled.id).unwrap().report.is_none());
    }
    #[test]
    fn interrupted_supervisor_is_reconciled_and_does_not_pin_retained_sources() {
        let temp = tempfile::tempdir().unwrap();
        let (store, mut receipt, capture) = fixture(temp.path());
        let custody = store.custody(receipt.id).unwrap();
        store.create(&receipt, &capture).unwrap();
        assert_eq!(store.hidden_receipts().unwrap()[0].state, "queued");
        drop(custody);
        assert_eq!(
            Store::new(temp.path()).hidden_receipts().unwrap()[0].state,
            "interrupted"
        );
        receipt.state = "completed".into();
        for index in 0..MAX_SOURCES + 2 {
            receipt.id = Uuid::new_v4();
            receipt.source.artifact_id = Uuid::new_v4();
            receipt.started_at += index as u64 + 1;
            store.create(&receipt, &capture).unwrap();
        }
        assert_eq!(
            fs::read_dir(store.root.join("sources")).unwrap().count(),
            MAX_SOURCES
        );
    }
    #[test]
    fn recovery_ignores_receipt_temporaries_and_cleans_only_unreferenced_frames() {
        let temp = tempfile::tempdir().unwrap();
        let (store, mut receipt, capture) = fixture(temp.path());
        {
            let _guard = store.lock().unwrap();
            for i in 0..70 {
                fs::write(
                    store.root.join("receipts").join(format!(".tmp-{i}")),
                    b"interrupted write",
                )
                .unwrap();
            }
        }
        let custody = store.custody(receipt.id).unwrap();
        store.create(&receipt, &capture).unwrap();
        let bytes = png();
        store.frame(&mut receipt, &bytes, 1).unwrap();
        let orphan = store
            .root
            .join("frames")
            .join(format!("{}.png", Uuid::new_v4()));
        fs::write(&orphan, &bytes).unwrap();
        assert_eq!(store.hidden_receipts().unwrap()[0].state, "queued");
        assert!(store.hidden_playable(receipt.id).is_ok());
        assert!(!orphan.exists());
        assert!(store.hidden_frame(receipt.id, receipt.frames[0].id).is_ok());
        drop(custody);
    }
    #[test]
    fn failed_receipt_commit_rolls_back_source_and_frame_artifacts() {
        let temp = tempfile::tempdir().unwrap();
        let (store, mut receipt, capture) = fixture(temp.path());
        receipt.actions = vec![json!(null); 2049];
        assert!(store.create(&receipt, &capture).is_err());
        assert_eq!(fs::read_dir(store.root.join("sources")).unwrap().count(), 0);
        assert!(store.frame(&mut receipt, &png(), 0).is_err());
        assert!(receipt.frames.is_empty());
        assert_eq!(fs::read_dir(store.root.join("frames")).unwrap().count(), 0);
    }
    #[cfg(unix)]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // serializes sync and async Quota tests sharing the per-UID slot directory
    async fn child_keeps_kernel_custody_after_native_admission_drops() {
        let _lock = quota_test_lock();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_string_lossy().into_owned();
        let quota = Quota::acquire(&root).unwrap();
        let mut command = cadre_process::tokio_command("/bin/cat");
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null());
        quota.inherit(&mut command).unwrap();
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take();
        drop(command);
        drop(quota);
        assert!(Quota::acquire(&root).is_err());
        drop(stdin);
        assert!(child.wait().await.unwrap().success());
        assert!(Quota::acquire(&root).is_ok());
    }
    #[tokio::test]
    #[ignore = "requires explicit Node/Playwright/Chrome paths and exclusive browser lease"]
    async fn native_browser_lifecycle_persists_pngs_inputs_and_releases_cancelled_custody() {
        let node = std::env::var("CADRE_HIDDEN_TEST_NODE").expect("CADRE_HIDDEN_TEST_NODE");
        let package =
            std::env::var("CADRE_HIDDEN_TEST_PACKAGE").expect("CADRE_HIDDEN_TEST_PACKAGE");
        let temp = tempfile::tempdir().unwrap();
        let (store, receipt, capture) = fixture(temp.path());
        let root = receipt.scope.project_root.clone();
        let mut quota = Quota::acquire(&root).unwrap();
        quota.bind(&store, receipt.id).unwrap();
        store.create(&receipt, &capture).unwrap();
        let (_cancel, receiver) = tokio::sync::watch::channel(false);
        let program = Program {
            opening_ms: 1000,
            play_ms: 1000,
            start_ms: 1000,
            long_ms: 1000,
            settle_ms: 0,
            ..Program::default()
        };
        super::super::runner::run(
            store.clone(),
            receipt.clone(),
            capture,
            Path::new(&node),
            Path::new(&package),
            program.clone(),
            quota,
            receiver,
        )
        .await
        .unwrap();
        let completed = store.hidden_receipt(receipt.id).unwrap();
        assert_eq!(completed.state, "completed");
        assert!(!completed.actions.is_empty());
        assert!(!completed.frames.is_empty());
        assert!(completed.report.is_some());
        for frame in &completed.frames {
            assert!(!store.hidden_frame(receipt.id, frame.id).unwrap().is_empty());
        }
        let mut next = receipt.clone();
        next.id = Uuid::new_v4();
        next.source.artifact_id = Uuid::new_v4();
        let capture = store.hidden_playable(receipt.id).unwrap();
        let mut quota = Quota::acquire(&root).unwrap();
        quota.bind(&store, next.id).unwrap();
        store.create(&next, &capture).unwrap();
        let (cancel, receiver) = tokio::sync::watch::channel(false);
        let running_store = store.clone();
        let id = next.id;
        let task = tokio::spawn(async move {
            super::super::runner::run(
                running_store,
                next,
                capture,
                Path::new(&node),
                Path::new(&package),
                program,
                quota,
                receiver,
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        cancel.send(true).unwrap();
        assert_eq!(task.await.unwrap().unwrap_err(), "cancelled");
        assert_eq!(store.hidden_receipt(id).unwrap().state, "cancelled");
        assert!(Quota::acquire(&root).is_ok());
        assert_eq!(store.hidden_receipt(receipt.id).unwrap().state, "completed");
    }
    #[test]
    fn kernel_quota_is_shared_across_independent_instances_and_released_on_drop() {
        // Concurrent sibling tests that fork/exec can briefly hold a CLOEXEC copy of a dropped
        // flock fd on macOS until exec completes; poll briefly after drop before failing.
        fn acquire_after_release(root: &str) -> Quota {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
            loop {
                match Quota::acquire(root) {
                    Ok(quota) => return quota,
                    Err(err) => {
                        let busy = err.contains("Another daemon is checking")
                            || err.contains("Two hidden game checks are already running");
                        if !busy || std::time::Instant::now() >= deadline {
                            panic!("quota acquire failed after drop: {err}");
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
            }
        }
        let _lock = quota_test_lock();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_string_lossy().into_owned();
        let one = Quota::acquire(&root).unwrap();
        assert!(Quota::acquire(&root).is_err());
        let two = Quota::acquire(&format!("{root}/two")).unwrap();
        assert!(Quota::acquire(&format!("{root}/three")).is_err());
        drop(two);
        let three = acquire_after_release(&format!("{root}/three"));
        drop(three);
        drop(one);
        let _reacquired = acquire_after_release(&root);
    }
}
