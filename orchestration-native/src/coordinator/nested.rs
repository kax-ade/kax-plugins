//! Consented file-bearing forks. Original nested histories change only at explicit landing.
use super::{git, join_relative, message, store, tool_path, DirectoryIdentity, Result, MAX_BYTES};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

#[cfg(all(test, any(unix, windows)))]
mod tests;

const BACKUP: &str = ".git.cadre-backup";
const MAX_REPOSITORIES: usize = 16;
const MAX_FILES: usize = 4096;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CONTENT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MetadataIdentity {
    device: u64,
    inode: u64,
    directory: bool,
    git_file: Option<String>,
}
impl MetadataIdentity {
    fn read(path: &Path) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            let metadata = std::fs::symlink_metadata(path).map_err(message)?;
            if !metadata.is_dir() && !metadata.is_file() {
                return Err(
                    "Nested Git metadata must be a real file or directory, not a link.".into(),
                );
            }
            let git_file = if metadata.is_file() {
                if metadata.len() > 4096 {
                    return Err("The nested Git file exceeds its inspection bound.".into());
                }
                Some(std::fs::read_to_string(path).map_err(message)?)
            } else {
                None
            };
            Ok(Self {
                device: metadata.dev(),
                inode: metadata.ino(),
                directory: metadata.is_dir(),
                git_file,
            })
        }
        #[cfg(windows)]
        {
            let id = cadre_daemon_support::win_fs::physical_identity_raw(path).map_err(message)?;
            if id.is_reparse_point {
                return Err(
                    "Nested Git metadata must be a real file or directory, not a link.".into(),
                );
            }
            let git_file = if !id.is_dir {
                if id.size > 4096 {
                    return Err("The nested Git file exceeds its inspection bound.".into());
                }
                let parent = path.parent().ok_or("Nested Git metadata has no parent.")?;
                let name = path.file_name().ok_or("Nested Git metadata has no name.")?;
                let bytes =
                    cadre_daemon_support::win_fs::read_bounded(parent, Path::new(name), 4096)
                        .map_err(message)?;
                Some(String::from_utf8(bytes).map_err(message)?)
            } else {
                None
            };
            Ok(Self {
                device: id.volume,
                inode: id.file_id,
                directory: id.is_dir,
                git_file,
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = path;
            Err("Nested repository adoption currently requires macOS, Linux, or Windows.".into())
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Repository {
    pub path: String,
    pub head: String,
    pub tree: String,
    pub branch: Option<String>,
    pub checkout: DirectoryIdentity,
    pub administration: DirectoryIdentity,
    pub common: DirectoryIdentity,
    pub metadata: MetadataIdentity,
    pub gitlink: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Phase {
    Preparing,
    Reviewed,
    Accepted,
    LandingIntent,
    BackupsMoved,
    IndexConverted,
    FilesInstalled,
    RefsPublished,
    Applied,
    Restored,
}
impl Phase {
    fn uncertain(&self) -> bool {
        matches!(
            self,
            Self::LandingIntent
                | Self::BackupsMoved
                | Self::IndexConverted
                | Self::FilesInstalled
                | Self::RefsPublished
        )
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Intent {
    pub source: String,
    pub original_index: PathBuf,
    pub original_index_sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Snapshot {
    pub id: Uuid,
    pub phase: Phase,
    pub owner: String,
    pub root: DirectoryIdentity,
    pub repository: DirectoryIdentity,
    pub administration: DirectoryIdentity,
    pub before: String,
    pub branch: String,
    pub repositories: Vec<Repository>,
    pub worktree: PathBuf,
    pub worktree_identity: Option<DirectoryIdentity>,
    pub commit: Option<String>,
    pub intent: Option<Intent>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct History {
    version: u32,
    snapshots: Vec<Snapshot>,
    active: Option<Uuid>,
}

impl Default for History {
    fn default() -> Self {
        Self {
            version: 1,
            snapshots: vec![],
            active: None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Authority {
    path: PathBuf,
}
pub(crate) struct Locked {
    authority: PathBuf,
    file: PathBuf,
    _lock: File,
    history: History,
}
impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self._lock.unlock();
    }
}
struct OriginalIndexLock {
    file: Option<File>,
    path: Option<PathBuf>,
}
impl Drop for OriginalIndexLock {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            if let Some(file) = self.file.take() {
                if self.path.is_some() {
                    cadre_daemon_support::win_fs::mark_delete_on_close(&file);
                }
                drop(file);
                return;
            }
        }
        drop(self.file.take());
        if let Some(path) = &self.path {
            let _ = std::fs::remove_file(path);
        }
    }
}
// Git writer locks plus a regular-file worktrees namespace gate, held through relocation.
// Directory descriptors follow a renamed .git on Unix; on Windows we record physical identity
// and release handles so NTFS allows relocating .git, then delete by verified identity on drop.
struct NestedGitLock {
    #[cfg(unix)]
    _file: File,
    #[cfg(unix)]
    directory: File,
    #[cfg(unix)]
    name: std::ffi::OsString,
    #[cfg(windows)]
    name: std::ffi::OsString,
    #[cfg(windows)]
    path: PathBuf,
    #[cfg(windows)]
    volume: u64,
    #[cfg(windows)]
    file_id: u64,
}
impl NestedGitLock {
    #[cfg(all(test, any(unix, windows)))]
    fn acquire(path: &Path) -> Result<Self> {
        let parent = path.parent().ok_or("A nested Git lock has no parent.")?;
        let directory = open_dir_nofollow(parent)?;
        Self::acquire_in(path, directory)
    }
    fn owns(&self, path: &Path) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            path.file_name() == Some(self.name.as_os_str())
                && self
                    ._file
                    .metadata()
                    .ok()
                    .zip(std::fs::symlink_metadata(path).ok())
                    .is_some_and(|(held, current)| {
                        current.is_file()
                            && held.dev() == current.dev()
                            && held.ino() == current.ino()
                    })
        }
        #[cfg(windows)]
        {
            path.file_name() == Some(self.name.as_os_str())
                && cadre_daemon_support::win_fs::physical_identity(path).is_ok_and(|current| {
                    !current.is_dir
                        && current.volume == self.volume
                        && current.file_id == self.file_id
                })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = path;
            false
        }
    }
    fn acquire_in(path: &Path, directory: File) -> Result<Self> {
        let name = path
            .file_name()
            .ok_or("A nested Git lock has no name.")?
            .to_owned();
        if !directory.metadata().map_err(message)?.is_dir() {
            return Err("A nested Git lock parent is not a real directory.".into());
        }
        #[cfg(unix)]
        {
            let descriptor = rustix::fs::openat(
                &directory,
                &name,
                rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::CREATE
                    | rustix::fs::OFlags::EXCL | rustix::fs::OFlags::CLOEXEC
                    | rustix::fs::OFlags::NOFOLLOW,
                rustix::fs::Mode::from_bits_truncate(0o600),
            ).map_err(|e| format!("Nested Git writer lock is held or unavailable: {}: {e}. No metadata was converted.", path.display()))?;
            Ok(Self {
                _file: File::from(descriptor),
                directory,
                name,
            })
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            use windows_sys::Win32::Foundation::GENERIC_WRITE;
            use windows_sys::Win32::Storage::FileSystem::{
                DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
                FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            let dir_id =
                cadre_daemon_support::win_fs::handle_identity(&directory).map_err(message)?;
            if !dir_id.is_dir || dir_id.is_reparse_point {
                return Err("A nested Git lock parent is not a real directory.".into());
            }
            let dir_final =
                cadre_daemon_support::win_fs::final_path(&directory).map_err(message)?;
            let target = dir_final.join(&name);
            let file = OpenOptions::new()
                .write(true)
                .access_mode(GENERIC_WRITE | FILE_READ_ATTRIBUTES | DELETE)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .create_new(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&target)
                .map_err(|e| {
                    format!(
                        "Nested Git writer lock is held or unavailable: {}: {e}. No metadata was converted.",
                        path.display()
                    )
                })?;
            let id =
                match (|| -> Result<(cadre_daemon_support::win_fs::PhysicalIdentity, PathBuf)> {
                    cadre_daemon_support::win_fs::ensure_disk_file(&file).map_err(message)?;
                    let id =
                        cadre_daemon_support::win_fs::handle_identity(&file).map_err(message)?;
                    if id.is_dir || id.is_reparse_point {
                        return Err("Nested Git lock must be a regular file.".into());
                    }
                    let final_p =
                        cadre_daemon_support::win_fs::final_path(&file).map_err(message)?;
                    if !final_p.starts_with(&dir_final) {
                        return Err("Nested Git lock escaped its administration directory.".into());
                    }
                    Ok((id, final_p))
                })() {
                    Ok(v) => v,
                    Err(e) => {
                        cadre_daemon_support::win_fs::mark_delete_on_close(&file);
                        return Err(e);
                    }
                };
            drop(file);
            drop(directory);
            Ok(Self {
                name,
                path: id.1,
                volume: id.0.volume,
                file_id: id.0.file_id,
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (directory, name);
            Err("Nested Git writer custody requires macOS, Linux, or Windows.".into())
        }
    }
}
impl Drop for NestedGitLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = rustix::fs::unlinkat(&self.directory, &self.name, rustix::fs::AtFlags::empty());
        #[cfg(windows)]
        let _ =
            cadre_daemon_support::win_fs::delete_file_by_id(&self.path, self.volume, self.file_id);
    }
}
fn open_dir_nofollow(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    store::secure(&mut options);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let directory = options.open(path).map_err(message)?;
    #[cfg(windows)]
    {
        let id = cadre_daemon_support::win_fs::handle_identity(&directory).map_err(message)?;
        if !id.is_dir || id.is_reparse_point {
            return Err("Nested Git directory must be a real non-reparse directory.".into());
        }
    }
    Ok(directory)
}
fn nested_lock_parent(
    snapshot: &Snapshot,
    path: &Path,
    admission: Option<&(dyn Fn() -> Result<()> + Send + Sync)>,
) -> Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let parent = path.parent().ok_or("A nested Git lock has no parent.")?;
        let anchor = snapshot
            .repositories
            .iter()
            .flat_map(|r| [&r.administration, &r.common])
            .filter(|identity| parent.starts_with(&identity.canonical))
            .max_by_key(|identity| identity.canonical.components().count())
            .ok_or("The nested Git lock escaped recorded administration.")?;
        anchor.check()?;
        let mut options = OpenOptions::new();
        options.read(true);
        store::secure(&mut options);
        let mut directory = options.open(&anchor.canonical).map_err(message)?;
        let metadata = directory.metadata().map_err(message)?;
        if metadata.dev() != anchor.device || metadata.ino() != anchor.inode {
            return Err("Nested Git lock administration changed identity.".into());
        }
        for component in parent
            .strip_prefix(&anchor.canonical)
            .map_err(message)?
            .components()
        {
            let Component::Normal(name) = component else {
                return Err("An invalid nested Git lock path was retained.".into());
            };
            let flags = rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::DIRECTORY
                | rustix::fs::OFlags::CLOEXEC
                | rustix::fs::OFlags::NOFOLLOW;
            let descriptor =
                match rustix::fs::openat(&directory, name, flags, rustix::fs::Mode::empty()) {
                    Ok(descriptor) => descriptor,
                    Err(rustix::io::Errno::NOENT) => {
                        if let Some(admit) = admission {
                            admit()?;
                        }
                        // Packed branches may have no loose-ref parent. Create only empty
                        // directories under a held no-follow Git administration descriptor.
                        match rustix::fs::mkdirat(
                            &directory,
                            name,
                            rustix::fs::Mode::from_bits_truncate(0o700),
                        ) {
                            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                            Err(error) => return Err(message(error)),
                        }
                        rustix::fs::openat(&directory, name, flags, rustix::fs::Mode::empty())
                            .map_err(message)?
                    }
                    Err(error) => return Err(message(error)),
                };
            directory = File::from(descriptor);
        }
        Ok(directory)
    }
    #[cfg(windows)]
    {
        let parent = path.parent().ok_or("A nested Git lock has no parent.")?;
        let anchor = snapshot
            .repositories
            .iter()
            .flat_map(|r| [&r.administration, &r.common])
            .filter(|identity| parent.starts_with(&identity.canonical))
            .max_by_key(|identity| identity.canonical.components().count())
            .ok_or("The nested Git lock escaped recorded administration.")?;
        anchor.check()?;
        let mut directory = open_dir_nofollow(&anchor.canonical)?;
        let id = cadre_daemon_support::win_fs::handle_identity(&directory).map_err(message)?;
        if id.volume != anchor.device || id.file_id != anchor.inode {
            return Err("Nested Git lock administration changed identity.".into());
        }
        let mut current_final =
            cadre_daemon_support::win_fs::final_path(&directory).map_err(message)?;
        for component in parent
            .strip_prefix(&anchor.canonical)
            .map_err(message)?
            .components()
        {
            let Component::Normal(name) = component else {
                return Err("An invalid nested Git lock path was retained.".into());
            };
            let next_path = current_final.join(name);
            let next_dir = match open_dir_nofollow(&next_path) {
                Ok(dir) => dir,
                Err(_)
                    if std::fs::symlink_metadata(&next_path)
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                {
                    if let Some(admit) = admission {
                        admit()?;
                    }
                    match std::fs::create_dir(&next_path) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(message(e)),
                    }
                    open_dir_nofollow(&next_path)?
                }
                Err(error) => return Err(error),
            };
            let next_final =
                cadre_daemon_support::win_fs::final_path(&next_dir).map_err(message)?;
            if !next_final.starts_with(&current_final) {
                return Err("Nested Git lock parent escaped recorded administration.".into());
            }
            directory = next_dir;
            current_final = next_final;
        }
        Ok(directory)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (snapshot, path, admission);
        Err("Nested Git writer custody requires macOS, Linux, or Windows.".into())
    }
}
fn nested_lock_paths(snapshot: &Snapshot, moved: bool) -> Vec<PathBuf> {
    let mut paths = std::collections::BTreeSet::new();
    for repository in &snapshot.repositories {
        let admin = &repository.administration.canonical;
        paths.insert(admin.join("index.lock"));
        paths.insert(admin.join("HEAD.lock"));
        paths.insert(repository.common.canonical.join("packed-refs.lock"));
        // A single-checkout child has no worktrees namespace. This create-new regular
        // file makes ordinary Git registration fail even if it already inventoried
        // worktrees before custody. Never replace any preexisting namespace.
        paths.insert(repository.common.canonical.join("worktrees"));
        if let Some(branch) = &repository.branch {
            paths.insert(join_relative(
                &repository.common.canonical,
                &format!("{branch}.lock"),
            ));
        }
    }
    paths
        .into_iter()
        .map(|path| {
            if moved {
                remap_administration(&path, snapshot)
            } else {
                path
            }
        })
        .collect()
}
fn terminal_locks_clear(snapshot: &Snapshot, moved: bool) -> Result<()> {
    let mut paths = nested_lock_paths(snapshot, moved);
    paths.push(snapshot.administration.canonical.join("index.lock"));
    paths.push(snapshot.administration.canonical.join("HEAD.lock"));
    paths.push(join_relative(
        &snapshot.repository.canonical,
        &format!("{}.lock", snapshot.branch),
    ));
    for path in paths {
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
            _ => return Err(format!("A Git writer/recovery lock remains at {}. Inspect it manually before terminal reconciliation.", path.display())),
        }
    }
    Ok(())
}
pub(crate) struct Landing {
    locked: Locked,
    source: DirectoryIdentity,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Inspection {
    pub snapshot: Option<Snapshot>,
    pub classification: String,
    pub detail: String,
    pub backups: Vec<(String, PathBuf, PathBuf)>,
}
impl Locked {
    fn active(&self) -> Option<&Snapshot> {
        self.history
            .active
            .and_then(|id| self.history.snapshots.iter().find(|s| s.id == id))
    }
    fn active_mut(&mut self) -> Result<&mut Snapshot> {
        let id = self
            .history
            .active
            .ok_or("No nested snapshot was reviewed.")?;
        self.history
            .snapshots
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or("The active nested snapshot is missing.".into())
    }
    fn save(&self) -> Result<()> {
        let bytes = serde_json::to_vec(&self.history).map_err(message)?;
        if bytes.len() > MAX_BYTES {
            return Err("Nested adoption storage is full. No history was discarded.".into());
        }
        #[cfg(unix)]
        {
            let mut temporary =
                tempfile::NamedTempFile::new_in(&self.authority).map_err(message)?;
            temporary.write_all(&bytes).map_err(message)?;
            temporary.as_file().sync_all().map_err(message)?;
            temporary
                .persist(&self.file)
                .map_err(|e| message(e.error))?;
            File::open(&self.authority)
                .and_then(|f| f.sync_all())
                .map_err(message)?;
        }
        #[cfg(windows)]
        {
            let name = self
                .file
                .file_name()
                .ok_or("Missing nested adoption history filename.")?;
            cadre_daemon_support::win_fs::write_atomic(
                &self.authority,
                Path::new(name),
                &bytes,
                true,
            )
            .map_err(message)?;
        }
        Ok(())
    }
    fn phase(&mut self, phase: Phase) -> Result<()> {
        self.active_mut()?.phase = phase;
        self.save()
    }
}

impl Authority {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
    fn lock(&self, root: &Path) -> Result<Locked> {
        self.lock_mode(root, true)
    }
    fn read(&self, root: &Path) -> Result<Locked> {
        self.lock_mode(root, false)
    }
    fn lock_mode(&self, root: &Path, write: bool) -> Result<Locked> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        builder.create(&self.path).map_err(message)?;
        if !std::fs::symlink_metadata(&self.path)
            .map_err(message)?
            .is_dir()
        {
            return Err("Nested adoption authority must be a real private directory.".into());
        }
        let authority = store::private_dir_canonical(&self.path)?;
        let canonical = root.canonicalize().map_err(message)?;
        let key = hex(&Sha256::digest(canonical.as_os_str().as_encoded_bytes()));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        store::secure(&mut options);
        let lock = options
            .open(authority.join(format!("{key}.lock")))
            .map_err(message)?;
        store::private(&lock, false)?;
        let admission = if write {
            lock.try_lock()
        } else {
            lock.try_lock_shared()
        };
        admission.map_err(|_| "Another G10/G14 nested-repository operation holds this project. Refresh after it settles.")?;
        let file = authority.join(format!("{key}.json"));
        let mut options = OpenOptions::new();
        options.read(true);
        store::secure(&mut options);
        let history = match options.open(&file) {
            Ok(input) => {
                store::private(&input, false)?;
                let mut bytes = Vec::new();
                input
                    .take((MAX_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)
                    .map_err(message)?;
                if bytes.len() > MAX_BYTES {
                    return Err("Nested adoption record exceeds its bound.".into());
                }
                let history: History = serde_json::from_slice(&bytes)
                    .map_err(|_| "Nested adoption history is invalid; it was retained.")?;
                if history.version != 1
                    || history.snapshots.len() > 64
                    || history.snapshots.iter().any(|s| {
                        s.id.is_nil()
                            || s.owner.is_empty()
                            || s.owner.len() > 1024
                            || !s.branch.starts_with("refs/heads/")
                            || s.root.canonical != canonical
                            || s.repositories.is_empty()
                            || s.repositories.len() > MAX_REPOSITORIES
                            || !git::sha(&s.before)
                            || s.commit.as_ref().is_some_and(|c| !git::sha(c))
                            || s.worktree != authority.join(format!("snapshot-{}", s.id.simple()))
                            || s.worktree_identity
                                .as_ref()
                                .is_some_and(|w| w.canonical != s.worktree)
                            || s.intent.as_ref().is_some_and(|i| {
                                !git::sha(&i.source)
                                    || i.original_index
                                        != authority.join(format!("{}.index", s.id.simple()))
                                    || i.original_index_sha256.len() != 64
                                    || !i
                                        .original_index_sha256
                                        .bytes()
                                        .all(|b| b.is_ascii_hexdigit())
                            })
                            || (s.phase.uncertain() && (s.intent.is_none() || s.commit.is_none()))
                            || (s.phase != Phase::Preparing && s.commit.is_none())
                            || s.repositories.iter().any(|r| {
                                !relative(&r.path) || !git::sha(&r.head) || !git::sha(&r.tree)
                            })
                    })
                    || history
                        .snapshots
                        .iter()
                        .enumerate()
                        .any(|(n, s)| history.snapshots[..n].iter().any(|prior| prior.id == s.id))
                    || history
                        .active
                        .is_some_and(|id| !history.snapshots.iter().any(|s| s.id == id))
                {
                    return Err("Nested adoption custody is invalid; no state was replaced.".into());
                }
                history
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => History::default(),
            Err(e) => return Err(message(e)),
        };
        Ok(Locked {
            authority,
            file,
            _lock: lock,
            history,
        })
    }

    pub async fn review(
        &self,
        root: &Path,
        owner: &str,
        admission: &(dyn Fn() -> Result<()> + Send + Sync),
    ) -> Result<Snapshot> {
        let mut locked = self.lock(root)?;
        if locked.active().is_some_and(|s| s.phase.uncertain()) {
            return Err("An earlier nested landing is uncertain. Inspect and reconcile it before another review.".into());
        }
        if locked.history.snapshots.len() >= 64 {
            return Err("This project retains 64 nested reviews. No history was removed.".into());
        }
        let repositories = discover(root).await?;
        if repositories.is_empty() {
            return Err("This project has no initialized nested repositories to adopt.".into());
        }
        clean_except(root, &direct_paths(&repositories, "")).await?;
        let id = Uuid::new_v4();
        let mut snapshot = Snapshot {
            id,
            phase: Phase::Preparing,
            owner: owner.into(),
            root: DirectoryIdentity::read(root)?,
            repository: git::repository(root).await?,
            administration: git::administration(root).await?,
            before: git::head(root).await?,
            branch: git::branch(root).await?,
            repositories,
            worktree: locked.authority.join(format!("snapshot-{}", id.simple())),
            worktree_identity: None,
            commit: None,
            intent: None,
        };
        admission()?;
        locked.history.snapshots.push(snapshot.clone());
        locked.history.active = Some(id);
        locked.save()?;
        let snapshot_worktree_arg = tool_path(&snapshot.worktree)?;
        git::run(
            root,
            &[
                "worktree",
                "add",
                "--detach",
                "--no-checkout",
                &snapshot_worktree_arg,
                &snapshot.before,
            ],
        )
        .await?;
        let identity = DirectoryIdentity::read(&snapshot.worktree)?;
        snapshot.worktree_identity = Some(identity.clone());
        locked.active_mut()?.worktree_identity = Some(identity);
        locked.save()?;
        git::run(&snapshot.worktree, &["read-tree", &snapshot.before]).await?;
        for repository in &snapshot.repositories {
            // Only the reviewed absolute local checkout is a transport target. No remote,
            // recursive submodule fetch, hooks, maintenance, or FETCH_HEAD update is allowed.
            let checkout_arg = tool_path(&repository.checkout.canonical)?;
            git::run(
                root,
                &[
                    "-c",
                    "protocol.allow=never",
                    "-c",
                    "protocol.file.allow=always",
                    "-c",
                    "gc.auto=0",
                    "-c",
                    "maintenance.auto=false",
                    "fetch",
                    "--no-tags",
                    "--upload-pack=git-upload-pack",
                    "--no-auto-maintenance",
                    "--no-write-fetch-head",
                    "--no-recurse-submodules",
                    &checkout_arg,
                    &repository.head,
                ],
            )
            .await?;
            git::run(
                &snapshot.worktree,
                &["update-index", "--force-remove", "--", &repository.path],
            )
            .await?;
            git::run(
                &snapshot.worktree,
                &[
                    "read-tree",
                    &format!("--prefix={}/", repository.path),
                    &repository.head,
                ],
            )
            .await?;
        }
        let tree = git::run(&snapshot.worktree, &["write-tree"]).await?;
        let commit = git::run(
            &snapshot.worktree,
            &[
                "-c",
                "user.name=Cadre",
                "-c",
                "user.email=cadre@localhost",
                "commit-tree",
                tree.trim(),
                "-p",
                &snapshot.before,
                "-m",
                "cadre: version consented nested repository files",
            ],
        )
        .await?;
        let commit = commit.trim().to_owned();
        if !git::sha(&commit) {
            return Err("Git did not create an exact nested snapshot.".into());
        }
        git::preserve(root, id, "nested-snapshot", &commit).await?;
        git::run(
            &snapshot.worktree,
            &["update-ref", "HEAD", &commit, &snapshot.before],
        )
        .await?;
        if git::run(
            &snapshot.worktree,
            &["config", "--get-regexp", "^filter\\."],
        )
        .await
        .is_ok()
        {
            return Err(
                "Snapshot checkout has configured Git filters; no filter was executed.".into(),
            );
        }
        git::run(&snapshot.worktree, &["checkout-index", "-a"]).await?;
        git::clean(&snapshot.worktree).await?;
        git::no_nested(&snapshot.worktree).await?;
        verify_tree_checkout(&snapshot.worktree, &commit).await?;
        snapshot.commit = Some(commit.clone());
        verify_ignored_compatibility(root, &snapshot, &snapshot.worktree).await?;
        verify_backup_protection(root, &snapshot, &snapshot.worktree, true).await?;
        verify_original(root, &snapshot).await?;
        verify_frozen(&snapshot).await?;
        verify_snapshot_bytes(root, &snapshot, &commit).await?;
        admission()?;
        let current = locked.active_mut()?;
        current.commit = Some(commit);
        current.phase = Phase::Reviewed;
        let result = current.clone();
        locked.save()?;
        Ok(result)
    }

    pub async fn accept(
        &self,
        root: &Path,
        owner: &str,
        id: Uuid,
        admission: &(dyn Fn() -> Result<()> + Send + Sync),
    ) -> Result<Snapshot> {
        let mut locked = self.lock(root)?;
        let snapshot = locked
            .active()
            .filter(|s| s.id == id && s.owner == owner && s.phase == Phase::Reviewed)
            .ok_or("This nested snapshot review expired; review the exact files again.")?
            .clone();
        verify_original(root, &snapshot).await?;
        verify_frozen(&snapshot).await?;
        verify_ignored_compatibility(root, &snapshot, &snapshot.worktree).await?;
        verify_backup_protection(root, &snapshot, &snapshot.worktree, true).await?;
        verify_snapshot_bytes(
            root,
            &snapshot,
            snapshot
                .commit
                .as_deref()
                .ok_or("Missing snapshot commit.")?,
        )
        .await?;
        admission()?;
        locked.phase(Phase::Accepted)?;
        Ok(locked.active().unwrap().clone())
    }

    /// Returns the effective fork base; a pending original conversion remains untouched.
    pub async fn original(&self, root: &Path) -> Result<Option<Snapshot>> {
        let locked = self.read(root)?;
        if let Some(snapshot) = locked.active() {
            if snapshot.phase.uncertain() {
                return Err("A nested landing is uncertain. Inspect its backups and reconcile the exact terminal state; it was not replayed.".into());
            }
            if snapshot.phase == Phase::Accepted {
                verify_original(root, snapshot).await?;
                verify_frozen(snapshot).await?;
                return Ok(Some(snapshot.clone()));
            }
        }
        git::no_nested(root).await?;
        git::clean(root).await?;
        Ok(None)
    }
    pub fn pending(&self, root: &Path) -> Result<bool> {
        Ok(self
            .read(root)?
            .active()
            .is_some_and(|s| s.phase == Phase::Accepted || s.phase.uncertain()))
    }
    pub fn owner(&self, root: &Path, owner: &str) -> Result<()> {
        if self.read(root)?.active().is_some_and(|s| {
            (s.phase == Phase::Accepted || s.phase.uncertain()) && s.owner != owner
        }) {
            return Err("This nested snapshot belongs to another local owner identity. No worker or landing was admitted.".into());
        }
        Ok(())
    }

    pub async fn begin_landing(
        &self,
        root: &Path,
        source: &str,
        source_worktree: &Path,
        explicit_owner: bool,
    ) -> Result<Option<Landing>> {
        let mut locked = self.lock(root)?;
        let Some(snapshot) = locked.active().cloned() else {
            git::no_nested(root).await?;
            git::clean(root).await?;
            return Ok(None);
        };
        if snapshot.phase.uncertain() {
            return Err("An earlier nested landing is uncertain; it was not replayed.".into());
        }
        if snapshot.phase != Phase::Accepted {
            git::no_nested(root).await?;
            git::clean(root).await?;
            return Ok(None);
        }
        if !explicit_owner {
            return Err("First nested conversion requires an explicit owner-confirmed landing. Automatic landing was held; the original remains intact.".into());
        }
        verify_original(root, &snapshot).await?;
        verify_frozen(&snapshot).await?;
        let source_identity = DirectoryIdentity::read(source_worktree)?;
        if git::repository(source_worktree).await? != snapshot.repository
            || git::head(source_worktree).await? != source
        {
            return Err(
                "The exact candidate source worktree changed before nested landing.".into(),
            );
        }
        verify_tree_checkout(source_worktree, source).await?;
        verify_ignored_compatibility(root, &snapshot, source_worktree).await?;
        verify_backup_protection(root, &snapshot, source_worktree, true).await?;
        let converted = snapshot
            .commit
            .as_deref()
            .ok_or("No file-bearing snapshot was retained.")?;
        git::run(root, &["merge-base", "--is-ancestor", converted, source])
            .await
            .map_err(|_| {
                "The landing candidate does not contain this exact consented nested snapshot."
            })?;
        verify_snapshot_bytes(root, &snapshot, converted).await?;
        refuse_collisions(root, converted, source).await?;
        let index = git::run(
            root,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )
        .await?;
        let mut options = OpenOptions::new();
        options.read(true);
        store::secure(&mut options);
        let input = options.open(index.trim()).map_err(message)?;
        if !input.metadata().map_err(message)?.is_file() {
            return Err("The original Git index is not a regular file.".into());
        }
        let mut bytes = Vec::new();
        input
            .take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(message)?;
        if bytes.len() > MAX_BYTES {
            return Err("The original index exceeds its recovery backup bound.".into());
        }
        let index_filename = format!("{}.index", snapshot.id.simple());
        let original_index = locked.authority.join(&index_filename);
        // Publish a completely flushed backup without overwrite. A crash before the
        // intent receipt may leave this exact file while consent is still Accepted;
        // retry can reuse only byte-identical private custody, never a partial/newer file.
        #[cfg(unix)]
        let publish_result: std::result::Result<(), std::io::Error> = (|| {
            let mut temporary = tempfile::NamedTempFile::new_in(&locked.authority)?;
            temporary.write_all(&bytes)?;
            temporary.as_file().sync_all()?;
            temporary
                .persist_noclobber(&original_index)
                .map(|_| ())
                .map_err(|e| e.error)
        })();
        #[cfg(windows)]
        let publish_result: std::result::Result<(), std::io::Error> =
            cadre_daemon_support::win_fs::write_atomic(
                &locked.authority,
                Path::new(&index_filename),
                &bytes,
                false,
            );
        match publish_result {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let mut options = OpenOptions::new();
                options.read(true);
                store::secure(&mut options);
                let mut retained = options.open(&original_index).map_err(message)?;
                store::private(&retained, false)?;
                if retained.metadata().map_err(message)?.len() != bytes.len() as u64 {
                    return Err("A retained index backup differs from this exact original. It was not overwritten.".into());
                }
                let mut existing = Vec::new();
                (&mut retained)
                    .take((MAX_BYTES + 1) as u64)
                    .read_to_end(&mut existing)
                    .map_err(message)?;
                if existing != bytes {
                    return Err("A retained index backup differs from this exact original. It was not overwritten.".into());
                }
            }
            Err(error) => return Err(message(error)),
        }
        #[cfg(unix)]
        File::open(&locked.authority)
            .and_then(|f| f.sync_all())
            .map_err(message)?;
        fault(root, "index-backup-created")?;
        locked.active_mut()?.intent = Some(Intent {
            source: source.into(),
            original_index,
            original_index_sha256: hex(&Sha256::digest(&bytes)),
        });
        locked.phase(Phase::LandingIntent)?;
        fault(root, "landing-intent")?;
        Ok(Some(Landing {
            locked,
            source: source_identity,
        }))
    }

    pub async fn inspect(&self, root: &Path) -> Result<Inspection> {
        let locked = self.read(root)?;
        inspect_locked(root, &locked).await
    }
    pub async fn reconcile(
        &self,
        root: &Path,
        owner: &str,
        id: Uuid,
        outcome: &str,
        admission: &(dyn Fn() -> Result<()> + Send + Sync),
    ) -> Result<Inspection> {
        let mut locked = self.lock(root)?;
        let snapshot = locked
            .active()
            .filter(|s| s.id == id && s.owner == owner && s.phase.uncertain())
            .ok_or("No uncertain nested landing belongs to this exact owner and snapshot.")?;
        let actual = inspect_locked(root, &locked).await?;
        let phase = match (outcome, actual.classification.as_str()) {
            ("original-restored", "original-intact") => Phase::Restored,
            ("landing-complete", "candidate-installed") => Phase::Applied,
            _ => return Err("The original or candidate terminal state is not fully verified. Backups and custody remain held; no Git operation was replayed.".into()),
        };
        // Reconciliation never installs files, restores metadata, or advances refs. The
        // owner must first establish a complete recorded terminal state outside this API.
        snapshot.root.check()?;
        admission()?;
        locked.phase(phase)?;
        inspect_locked(root, &locked).await
    }
}

impl Landing {
    fn snapshot(&self) -> &Snapshot {
        self.locked.active().unwrap()
    }
    pub fn conversion(&self) -> &str {
        self.snapshot().commit.as_deref().unwrap()
    }
    pub async fn validate(&self, root: &Path) -> Result<()> {
        self.validate_with_custody(root, &[]).await
    }
    async fn validate_with_custody(&self, root: &Path, custody: &[NestedGitLock]) -> Result<()> {
        verify_original_with_custody(root, self.snapshot(), custody).await?;
        verify_frozen(self.snapshot()).await?;
        self.source.check()?;
        let intent = self
            .snapshot()
            .intent
            .as_ref()
            .ok_or("Missing nested landing intent.")?;
        if git::repository(&self.source.canonical).await? != self.snapshot().repository
            || git::head(&self.source.canonical).await? != intent.source
        {
            return Err(
                "The candidate source repository or revision changed at conversion admission."
                    .into(),
            );
        }
        verify_tree_checkout(&self.source.canonical, &intent.source).await?;
        verify_ignored_compatibility(root, self.snapshot(), &self.source.canonical).await?;
        verify_backup_protection(root, self.snapshot(), &self.source.canonical, true).await?;
        verify_index_backup(root, self.snapshot(), true).await?;
        verify_snapshot_bytes(root, self.snapshot(), self.conversion()).await?;
        refuse_collisions(
            root,
            self.conversion(),
            &self
                .snapshot()
                .intent
                .as_ref()
                .ok_or("Missing nested landing intent.")?
                .source,
        )
        .await
    }
    pub async fn install_conversion(
        &mut self,
        root: &Path,
        admission: Option<&(dyn Fn() -> Result<()> + Send + Sync)>,
    ) -> Result<()> {
        self.validate(root).await?;
        if let Some(admit) = admission {
            admit()?;
        }
        let snapshot = self.snapshot().clone();
        // Prepare exact conversion bytes without writing the original index. Only an explicit
        // GIT_INDEX_FILE pointing inside private authority is admitted by this helper.
        let temporary = tempfile::tempdir_in(&self.locked.authority).map_err(message)?;
        let prepared_index = temporary.path().join("conversion.index");
        git::run_index(root, &prepared_index, &["read-tree", self.conversion()]).await?;
        git::run_index(root, &prepared_index, &["update-index", "--refresh"]).await?;
        let converted_index = std::fs::read(&prepared_index).map_err(message)?;
        if converted_index.len() > MAX_BYTES {
            return Err("The conversion index exceeds its recovery bound.".into());
        }
        let original_index = git::run(
            root,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )
        .await?;
        let original_index = Path::new(original_index.trim());
        let index_lock = PathBuf::from(format!("{}.lock", original_index.display()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        store::secure(&mut options);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            use windows_sys::Win32::Foundation::GENERIC_WRITE;
            use windows_sys::Win32::Storage::FileSystem::{
                DELETE, FILE_SHARE_DELETE, FILE_SHARE_READ,
            };
            options
                .access_mode(GENERIC_WRITE | DELETE)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
        }
        #[cfg(all(test, any(unix, windows)))]
        tests::before_index_lock(root).await;
        let mut custody = OriginalIndexLock {
            file: Some(options.open(&index_lock).map_err(|e| {
                format!("The original Git index is locked; no metadata was converted: {e}")
            })?),
            path: Some(index_lock.clone()),
        };
        let mut nested_custody = Vec::new();
        for path in nested_lock_paths(&snapshot, false) {
            if let Some(admit) = admission {
                admit()?;
            }
            let directory = nested_lock_parent(&snapshot, &path, admission)?;
            nested_custody.push(NestedGitLock::acquire_in(&path, directory)?);
        }
        // A parent staging operation that won the lock first is never overwritten. The complete
        // saved index is compared after acquiring the real writer mutex, before any original effect.
        self.validate_with_custody(root, &nested_custody).await?;
        // Append one fixed local exclusion. Tracked .gitignore files and their bytes are
        // untouched; a backup can never be swept into a future parent git add -A.
        let exclude = git::run(
            root,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "info/exclude",
            ],
        )
        .await?;
        let exclude = Path::new(exclude.trim());
        let parent = exclude
            .parent()
            .ok_or("The Git exclusion directory is missing.")?;
        let directory = open_dir_nofollow(parent)?;
        if !directory.metadata().map_err(message)?.is_dir() {
            return Err("The Git exclusion parent is not a real directory.".into());
        }
        snapshot.root.check()?;
        snapshot.administration.check()?;
        if let Some(admit) = admission {
            admit()?;
        }
        let mut file = open_conversion_exclusion(&directory)?;
        snapshot.root.check()?;
        snapshot.administration.check()?;
        if let Some(admit) = admission {
            admit()?;
        }
        file.write_all(format!("\n{BACKUP}\n").as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(message)?;
        #[cfg(unix)]
        directory.sync_all().map_err(message)?;
        drop(file);
        drop(directory);
        fault(root, "exclude-written")?;
        verify_backup_protection(root, &snapshot, &self.source.canonical, false).await?;
        // Deepest first: an outer standalone repository may hold its inner submodule's
        // actual Git directory. Its identity is retained and remapped, never followed.
        for repository in snapshot.repositories.iter().rev() {
            let directory = join_relative(root, &repository.path);
            if MetadataIdentity::read(&directory.join(".git"))? != repository.metadata {
                return Err(
                    "Nested metadata changed before its backup. The landing remains held.".into(),
                );
            }
            if let Some(admit) = admission {
                admit()?;
            }
            move_nested_git_backup(&directory)?;
            #[cfg(unix)]
            File::open(&directory)
                .and_then(|f| f.sync_all())
                .map_err(message)?;
            fault(root, &format!("backup:{}", repository.path))?;
        }
        self.locked.phase(Phase::BackupsMoved)?;
        fault(root, "backups-moved")?;
        {
            let lock_file = custody
                .file
                .as_mut()
                .ok_or("Missing original index lock.")?;
            lock_file
                .write_all(&converted_index)
                .and_then(|_| lock_file.sync_all())
                .map_err(message)?;
        }
        #[cfg(unix)]
        std::fs::rename(&index_lock, original_index).map_err(message)?;
        #[cfg(windows)]
        {
            let lock_file = custody
                .file
                .as_ref()
                .ok_or("Missing original index lock.")?;
            cadre_daemon_support::win_fs::rename_open_handle(lock_file, original_index, true)
                .map_err(message)?;
            custody.path = None;
            drop(custody.file.take());
        }
        #[cfg(unix)]
        {
            custody.path = None;
        }
        #[cfg(unix)]
        File::open(
            original_index
                .parent()
                .ok_or("The index parent is missing.")?,
        )
        .and_then(|f| f.sync_all())
        .map_err(message)?;
        fault(root, "index-read")?;
        self.locked.phase(Phase::IndexConverted)?;
        fault(root, "index-converted")
    }
    pub fn files_installed(&mut self) -> Result<()> {
        self.locked.phase(Phase::FilesInstalled)?;
        fault(&self.snapshot().root.canonical, "files-installed")
    }
    pub async fn finish(&mut self, root: &Path) -> Result<()> {
        self.locked.phase(Phase::RefsPublished)?;
        fault(root, "refs-published")?;
        verify_installed(root, self.snapshot()).await?;
        self.locked.phase(Phase::Applied)?;
        fault(root, "applied")
    }
}

fn open_conversion_exclusion(_directory: &File) -> Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let descriptor = rustix::fs::openat(
            _directory,
            "exclude",
            rustix::fs::OFlags::WRONLY
                | rustix::fs::OFlags::APPEND
                | rustix::fs::OFlags::CREATE
                | rustix::fs::OFlags::CLOEXEC
                | rustix::fs::OFlags::NOFOLLOW,
            rustix::fs::Mode::from_bits_truncate(0o600),
        )
        .map_err(message)?;
        let file = File::from(descriptor);
        let metadata = file.metadata().map_err(message)?;
        if !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.uid() != rustix::process::getuid().as_raw()
        {
            return Err(
                "The Git exclusion file must be an owner-controlled regular file with one link."
                    .into(),
            );
        }
        Ok(file)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        let dir_final = cadre_daemon_support::win_fs::final_path(_directory).map_err(message)?;
        let target = dir_final.join("exclude");
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&target)
            .map_err(message)?;
        cadre_daemon_support::win_fs::ensure_disk_file(&file).map_err(message)?;
        let id = cadre_daemon_support::win_fs::handle_identity(&file).map_err(message)?;
        let file_final = cadre_daemon_support::win_fs::final_path(&file).map_err(message)?;
        if id.is_dir || id.is_reparse_point || id.links != 1 || !file_final.starts_with(&dir_final)
        {
            return Err(
                "The Git exclusion file must be an owner-controlled regular file with one link."
                    .into(),
            );
        }
        Ok(file)
    }
    #[cfg(not(any(unix, windows)))]
    Err("Nested conversion requires macOS, Linux, or Windows.".into())
}

#[cfg(unix)]
fn move_nested_git_backup(directory: &Path) -> Result<()> {
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        directory.join(".git"),
        rustix::fs::CWD,
        directory.join(BACKUP),
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(message)
}

#[cfg(windows)]
fn move_nested_git_backup(directory: &Path) -> Result<()> {
    cadre_daemon_support::win_fs::move_file(&directory.join(".git"), &directory.join(BACKUP), false)
        .map_err(message)
}

#[cfg(not(any(unix, windows)))]
fn move_nested_git_backup(_directory: &Path) -> Result<()> {
    Err("Nested metadata conversion requires macOS, Linux, or Windows.".into())
}

async fn inspect_locked(root: &Path, locked: &Locked) -> Result<Inspection> {
    let Some(snapshot) = locked.active() else {
        return Ok(Inspection {
            snapshot: None,
            classification: "none".into(),
            detail: "No nested snapshot was reviewed.".into(),
            backups: vec![],
        });
    };
    snapshot.root.check()?;
    let original = async {
        terminal_locks_clear(snapshot, false)?;
        verify_original(root, snapshot).await?;
        verify_index_backup(root, snapshot, true).await?;
        if let Some(commit) = &snapshot.commit {
            verify_snapshot_bytes(root, snapshot, commit).await?;
        }
        Ok::<_, String>(())
    }
    .await;
    let (classification, detail) = if original.is_ok() {
        ("original-intact", "Original nested metadata, branch, index and committed checkout bytes match the frozen review. No conversion is inferred from a progress marker.".to_owned())
    } else {
        match verify_installed(root, snapshot).await {
            Ok(()) => ("candidate-installed", "The recorded candidate is fully installed and every original nested Git identity is present at its recorded backup location.".into()),
            Err(error) => ("manual-recovery-required", format!("The checkout is not a verified original or candidate terminal state. Preserve all edits, inspect the original index backup and metadata backups, then explicitly reconcile a fully restored original or completed candidate. {error}")),
        }
    };
    Ok(Inspection {
        snapshot: Some(snapshot.clone()),
        classification: classification.into(),
        detail,
        backups: snapshot
            .repositories
            .iter()
            .map(|r| {
                (
                    r.path.clone(),
                    join_relative(root, &r.path).join(BACKUP),
                    remap_administration(&r.administration.canonical, snapshot),
                )
            })
            .collect(),
    })
}
async fn verify_installed(root: &Path, snapshot: &Snapshot) -> Result<()> {
    snapshot.root.check()?;
    snapshot.repository.check()?;
    snapshot.administration.check()?;
    let intent = snapshot
        .intent
        .as_ref()
        .ok_or("No original landing intent was recorded.")?;
    if git::repository(root).await? != snapshot.repository
        || git::administration(root).await? != snapshot.administration
        || git::head(root).await? != intent.source
        || git::branch(root).await? != snapshot.branch
    {
        return Err(
            "The recorded candidate branch, revision or parent Git identity is not installed."
                .into(),
        );
    }
    terminal_locks_clear(snapshot, true)?;
    verify_index_backup(root, snapshot, false).await?;
    git::clean(root).await?;
    git::no_nested(root).await?;
    for repository in &snapshot.repositories {
        let original = join_relative(root, &repository.path).join(".git");
        if original.symlink_metadata().is_ok() {
            return Err(
                "A nested .git is still present or was recreated; metadata custody is mixed."
                    .into(),
            );
        }
        let backup = join_relative(root, &repository.path).join(BACKUP);
        if MetadataIdentity::read(&backup)? != repository.metadata {
            return Err(
                "An original nested metadata backup changed identity or Git-file bytes.".into(),
            );
        }
        let retained = remap_administration(&repository.administration.canonical, snapshot);
        let retained = tool_path(&retained)?;
        let head = git::run(
            root,
            &[
                "--git-dir",
                &retained,
                "rev-parse",
                "--verify",
                "HEAD^{commit}",
            ],
        )
        .await?;
        let branch = git::run(
            root,
            &["--git-dir", &retained, "symbolic-ref", "-q", "HEAD"],
        )
        .await
        .ok()
        .map(|b| b.trim().to_owned());
        if head.trim() != repository.head || branch != repository.branch {
            return Err("The retained nested history HEAD or branch changed.".into());
        }
        for directory in [&repository.administration, &repository.common] {
            let path = remap_administration(&directory.canonical, snapshot);
            let actual = DirectoryIdentity::read(&path)?;
            if actual.canonical != path
                || actual.device != directory.device
                || actual.inode != directory.inode
            {
                return Err(
                    "A retained nested Git administration directory changed identity.".into(),
                );
            }
        }
    }
    // Ordinary Git status may normalize bytes. Terminal recovery verifies actual committed
    // bytes and modes, not merely a quiet status output or a saved progress marker.
    verify_tree_checkout(root, &intent.source).await
}
async fn verify_index_backup(root: &Path, snapshot: &Snapshot, original: bool) -> Result<()> {
    let Some(intent) = &snapshot.intent else {
        return Ok(());
    };
    let read = |path: &Path| -> Result<Vec<u8>> {
        let mut options = OpenOptions::new();
        options.read(true);
        store::secure(&mut options);
        let input = options.open(path).map_err(message)?;
        if !input.metadata().map_err(message)?.is_file() {
            return Err("The retained index is not a regular file.".into());
        }
        let mut bytes = Vec::new();
        input
            .take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(message)?;
        if bytes.len() > MAX_BYTES {
            return Err("Index recovery verification exceeds its bound.".into());
        }
        Ok(bytes)
    };
    if hex(&Sha256::digest(read(&intent.original_index)?)) != intent.original_index_sha256 {
        return Err("The retained original index backup changed; custody remains held.".into());
    }
    if original {
        let index = git::run(
            root,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )
        .await?;
        if hex(&Sha256::digest(read(Path::new(index.trim()))?)) != intent.original_index_sha256 {
            return Err(
                "The original Git index does not exactly match its retained backup.".into(),
            );
        }
    }
    Ok(())
}
fn remap_administration(path: &Path, snapshot: &Snapshot) -> PathBuf {
    snapshot
        .repositories
        .iter()
        .filter(|r| r.metadata.directory)
        .filter_map(|r| {
            let original = join_relative(&snapshot.root.canonical, &r.path).join(".git");
            path.strip_prefix(&original).ok().map(|suffix| {
                (
                    original.components().count(),
                    join_relative(&snapshot.root.canonical, &r.path)
                        .join(BACKUP)
                        .join(suffix),
                )
            })
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, mapped)| mapped)
        .unwrap_or_else(|| path.to_owned())
}
async fn refuse_collisions(root: &Path, converted: &str, source: &str) -> Result<()> {
    let before = tree(root, converted).await?;
    let after = tree(root, source).await?;
    for entry in &after {
        if entry.mode == "160000" {
            return Err("A landing candidate introduced an invisible nested gitlink.".into());
        }
        if !before.iter().any(|old| old.path == entry.path)
            && join_relative(root, &entry.path).symlink_metadata().is_ok()
        {
            return Err(format!("The landing would replace an existing untracked or ignored path: {}. It was retained.", entry.path));
        }
        // A newly introduced file can replace a directory that holds ignored user data.
        for ancestor in Path::new(&entry.path)
            .ancestors()
            .skip(1)
            .filter(|p| !p.as_os_str().is_empty())
        {
            if let Ok(metadata) =
                join_relative(root, &ancestor.to_string_lossy()).symlink_metadata()
            {
                if !metadata.is_dir() && !before.iter().any(|old| Path::new(&old.path) == ancestor)
                {
                    return Err(
                        "A landing path traverses an untracked file or symlink. It was retained."
                            .into(),
                    );
                }
            }
        }
    }
    Ok(())
}

fn relative(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 4096
        && value.split('/').count() <= 32
        && Path::new(value)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        && !value
            .split('/')
            .any(|p| p.eq_ignore_ascii_case(".git") || p.eq_ignore_ascii_case(BACKUP))
        && !value.contains(['\0', '\\'])
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn direct_paths(repositories: &[Repository], parent: &str) -> Vec<String> {
    let prefix = if parent.is_empty() {
        String::new()
    } else {
        format!("{parent}/")
    };
    let mut candidates = repositories
        .iter()
        .filter_map(|r| r.path.strip_prefix(&prefix))
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    candidates.sort();
    let mut result: Vec<String> = Vec::new();
    for candidate in candidates {
        if !result
            .iter()
            .any(|p| candidate.starts_with(&format!("{p}/")))
        {
            result.push(candidate);
        }
    }
    result
}

async fn clean_except(root: &Path, nested: &[String]) -> Result<()> {
    if !git::run(root, &["rev-parse", "--shared-index-path"])
        .await?
        .trim()
        .is_empty()
    {
        return Err("Split Git indexes require manual adoption; the original index and shared index were retained unchanged.".into());
    }
    // git status/diff can execute clean drivers while comparing working bytes. Refuse
    // configured drivers before either command, including a dirty original parent.
    if git::run(root, &["config", "--get-regexp", "^filter\\."])
        .await
        .is_ok()
    {
        return Err("Configured Git checkout filters require manual adoption; native snapshots do not execute them.".into());
    }
    git::operations(root, None).await?;
    if !git::run(
        root,
        &["diff", "--cached", "--name-only", "-z", "HEAD", "--"],
    )
    .await?
    .is_empty()
    {
        return Err("The parent index has staged changes, including a nested path. Commit or unstage them explicitly before adoption or landing.".into());
    }
    let mut args = vec![
        "status".to_owned(),
        "--porcelain=v1".into(),
        "-z".into(),
        "--untracked-files=all".into(),
        "--ignore-submodules=none".into(),
        "--".into(),
        ".".into(),
    ];
    args.extend(nested.iter().map(|p| format!(":(literal,exclude){p}")));
    if !git::run(root, &args.iter().map(String::as_str).collect::<Vec<_>>())
        .await?
        .is_empty()
    {
        return Err("This checkout has uncommitted files outside the reviewed nested repositories. No files were committed, reset or removed.".into());
    }
    Ok(())
}

#[derive(Clone)]
struct TreeEntry {
    mode: String,
    object: String,
    path: String,
}
async fn tree(root: &Path, commit: &str) -> Result<Vec<TreeEntry>> {
    let listed = git::run(root, &["ls-tree", "-r", "-z", "--full-tree", commit]).await?;
    let mut result = Vec::new();
    for row in listed.split('\0').filter(|r| !r.is_empty()) {
        let (metadata, path) = row.split_once('\t').ok_or("Invalid Git tree entry.")?;
        let fields = metadata.split_whitespace().collect::<Vec<_>>();
        if fields.len() != 3 || !git::sha(fields[2]) || !relative(path) {
            return Err("The nested snapshot contains an unsupported or escaping path.".into());
        }
        result.push(TreeEntry {
            mode: fields[0].into(),
            object: fields[2].into(),
            path: path.into(),
        });
        if result.len() > MAX_FILES {
            return Err("Nested snapshots support at most 4,096 committed files.".into());
        }
    }
    Ok(result)
}

async fn discover(root: &Path) -> Result<Vec<Repository>> {
    discover_with_custody(root, &[]).await
}
async fn discover_with_custody(root: &Path, custody: &[NestedGitLock]) -> Result<Vec<Repository>> {
    let original_common = git::repository(root).await?;
    let format = git::run(root, &["rev-parse", "--show-object-format"]).await?;
    let mut pending = vec![(String::new(), root.to_owned())];
    let mut found = Vec::new();
    let mut files = 0;
    let mut bytes = 0;
    while let Some((parent, checkout)) = pending.pop() {
        let entries = tree(&checkout, "HEAD").await?;
        let mut children = entries
            .iter()
            .filter(|e| e.mode == "160000")
            .map(|e| (e.path.clone(), Some(e.object.clone())))
            .collect::<Vec<_>>();
        // The source folder scanner also recognizes standalone direct-child repositories.
        // Committed gitlinks above are recursive, so initialized deeper repositories are kept.
        for item in std::fs::read_dir(&checkout).map_err(message)? {
            let item = item.map_err(message)?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| "A nested path is not UTF-8.")?;
            if !name.starts_with('.')
                && ![
                    "node_modules",
                    "dist",
                    "build",
                    "out",
                    "export",
                    "assets",
                    "references",
                    "docs",
                    "public",
                    "coverage",
                ]
                .contains(&name.as_str())
                && item.file_type().map_err(message)?.is_dir()
                && item.path().join(".git").try_exists().map_err(message)?
                && !children.iter().any(|(path, _)| path == &name)
            {
                if entries
                    .iter()
                    .any(|e| e.path.starts_with(&format!("{name}/")))
                {
                    return Err("A nested repository overlaps ordinary files already tracked by its parent. Its identities were retained; explicit manual history repair is required.".into());
                }
                children.push((name, None));
            }
        }
        let exclusions = children
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        clean_except(&checkout, &exclusions).await?;
        for (path, gitlink) in children {
            let relative_path = if parent.is_empty() {
                path
            } else {
                format!("{parent}/{path}")
            };
            if !relative(&relative_path) {
                return Err("Unsupported nested path or nesting depth.".into());
            }
            let nested = join_relative(root, &relative_path);
            let identity = DirectoryIdentity::read(&nested)?;
            if identity.canonical != nested {
                return Err("Nested repository paths cannot traverse symlink directories.".into());
            }
            let metadata = MetadataIdentity::read(&nested.join(".git"))?;
            let common = git::repository(&nested).await?;
            if common == original_common {
                return Err("A nested tool worktree belongs to the parent repository. It was retained and cannot be adopted as a separate game repository.".into());
            }
            if git::run(&nested, &["rev-parse", "--show-object-format"]).await? != format {
                return Err(
                    "Parent and nested repositories must use the same Git object format.".into(),
                );
            }
            if git::run(&nested, &["config", "--get", "extensions.refStorage"])
                .await
                .is_ok_and(|storage| storage.trim() != "files")
            {
                return Err(
                    "Nested adoption requires Git's files reference backend for writer custody."
                        .into(),
                );
            }
            let administration = git::administration(&nested).await?;
            let namespace = common.canonical.join("worktrees");
            match std::fs::symlink_metadata(&namespace) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
                Ok(_) if custody.iter().any(|held| held.owns(&namespace)) => {},
                _ => return Err("A nested repository has an existing or unreadable worktrees namespace (linked, stale or interrupted). Preserve it and inspect manually before adoption.".into()),
            }
            // A linked child can have the same singleton inventory after pruning.
            // Its administration must itself be the common repository.
            if administration != common {
                return Err("A nested linked checkout cannot be adopted without affecting its common repository. Use explicit manual adoption.".into());
            }
            let worktrees = git::run(&nested, &["worktree", "list", "--porcelain", "-z"]).await?;
            let registered = worktrees
                .split('\0')
                .filter_map(|field| field.strip_prefix("worktree "))
                .collect::<Vec<_>>();
            // Git reports a submodule's primary checkout as its common admin path.
            let registered_canonical = registered
                .first()
                .and_then(|p| std::fs::canonicalize(p).ok());
            if registered.len() != 1
                || (registered_canonical.as_deref() != Some(nested.as_path())
                    && !(metadata.git_file.is_some()
                        && registered_canonical.as_deref() == Some(common.canonical.as_path())))
            {
                return Err("A nested repository has shared or linked worktrees. Moving its metadata could break another checkout; use explicit manual adoption instead.".into());
            }
            let head = git::head(&nested).await?;
            if gitlink.as_ref().is_some_and(|h| h != &head) {
                return Err("The initialized nested checkout differs from its committed gitlink. Commit or restore that pointer explicitly before review.".into());
            }
            if nested.join(BACKUP).try_exists().map_err(message)? {
                return Err("A nested metadata backup already exists. It was retained; inspect it before another adoption.".into());
            }
            // A checkout driver can execute arbitrary repository-configured programs. Refuse
            // configured conversion drivers instead of invoking them during native snapshots.
            if git::run(&nested, &["config", "--get-regexp", "^filter\\."])
                .await
                .is_ok()
                || git::run(root, &["config", "--get-regexp", "^filter\\."])
                    .await
                    .is_ok()
            {
                return Err("Configured Git checkout filters require manual adoption; native snapshots do not execute them.".into());
            }
            let nested_tree = git::run(&nested, &["rev-parse", "HEAD^{tree}"])
                .await?
                .trim()
                .to_owned();
            found.push(Repository {
                path: relative_path.clone(),
                head,
                tree: nested_tree,
                branch: git::branch(&nested).await.ok(),
                checkout: identity,
                administration,
                common,
                metadata,
                gitlink,
            });
            if found.len() > MAX_REPOSITORIES {
                return Err("Nested adoption supports at most 16 initialized repositories.".into());
            }
            pending.push((relative_path, nested));
        }
        for entry in entries.iter().filter(|e| e.mode != "160000") {
            if !matches!(entry.mode.as_str(), "100644" | "100755" | "120000") {
                return Err("Unsupported nested file mode.".into());
            }
            let size: u64 = git::run(&checkout, &["cat-file", "-s", &entry.object])
                .await?
                .trim()
                .parse()
                .map_err(message)?;
            files += 1;
            bytes += size;
            if size > MAX_FILE_BYTES || files > MAX_FILES || bytes > MAX_CONTENT_BYTES {
                return Err(
                    "Nested snapshot exceeds 4,096 files, 4 MiB per file or 64 MiB total.".into(),
                );
            }
            verify_entry(&checkout, entry).await?;
        }
    }
    let mut directories = vec![root.to_owned()];
    let mut seen = 0;
    while let Some(directory) = directories.pop() {
        for item in std::fs::read_dir(&directory).map_err(message)? {
            let item = item.map_err(message)?;
            seen += 1;
            if seen > 100_000 {
                return Err("Nested filesystem inspection reached its 100,000-entry bound.".into());
            }
            if item.file_name() == BACKUP {
                continue;
            }
            if item.file_name() == ".git" {
                if directory != root && !found.iter().any(|r| r.checkout.canonical == directory) {
                    return Err("An active nested repository lies outside the supported direct-child/gitlink graph. Open it separately; no original metadata was converted.".into());
                }
                continue;
            }
            if item.file_type().map_err(message)?.is_dir() {
                directories.push(item.path());
            }
        }
    }
    found.sort_by_key(|r| (r.path.split('/').count(), r.path.clone()));
    Ok(found)
}

async fn verify_frozen(snapshot: &Snapshot) -> Result<()> {
    let identity = snapshot
        .worktree_identity
        .as_ref()
        .ok_or("The frozen review has no retained worktree identity.")?;
    identity.check()?;
    let commit = snapshot
        .commit
        .as_deref()
        .ok_or("The frozen review has no commit.")?;
    if DirectoryIdentity::read(&snapshot.worktree)? != *identity
        || git::repository(&snapshot.worktree).await? != snapshot.repository
        || git::head(&snapshot.worktree).await? != commit
    {
        return Err(
            "The frozen review worktree, repository or revision changed. Review a fresh snapshot."
                .into(),
        );
    }
    if git::run(
        &snapshot.worktree,
        &["config", "--get-regexp", "^filter\\."],
    )
    .await
    .is_ok()
    {
        return Err(
            "The frozen checkout has configured Git filters; no filter was executed.".into(),
        );
    }
    git::clean(&snapshot.worktree).await?;
    git::no_nested(&snapshot.worktree).await?;
    verify_tree_checkout(&snapshot.worktree, commit).await
}
async fn verify_ignored_compatibility(
    root: &Path,
    snapshot: &Snapshot,
    candidate: &Path,
) -> Result<()> {
    for repository in &snapshot.repositories {
        let ignored = git::run(
            &join_relative(root, &repository.path),
            &[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "-z",
            ],
        )
        .await?;
        for path in ignored.split('\0').filter(|p| !p.is_empty()) {
            if !relative(path) {
                return Err("An ignored nested path is unsupported; its data was retained.".into());
            }
            let parent_path = format!("{}/{path}", repository.path);
            if git::run(
                candidate,
                &["check-ignore", "--no-index", "--", &parent_path],
            )
            .await
            .is_err()
            {
                return Err(format!("Ignored nested data would become untracked after conversion: {parent_path}. Preserve it under an explicit parent-compatible ignore rule before review or landing."));
            }
        }
    }
    Ok(())
}

async fn verify_backup_protection(
    root: &Path,
    snapshot: &Snapshot,
    candidate: &Path,
    simulate: bool,
) -> Result<()> {
    // info/exclude is weaker than tracked .gitignore. Prove protection under both
    // original and candidate rules before relocation, including any negations.
    let mut planned = tempfile::NamedTempFile::new().map_err(message)?;
    writeln!(planned, "{BACKUP}").map_err(message)?;
    let configuration = format!("core.excludesFile={}", tool_path(planned.path())?);
    for checkout in [root, candidate] {
        for repository in &snapshot.repositories {
            let backup = format!(
                "{}/{}{}",
                repository.path,
                BACKUP,
                if repository.metadata.directory {
                    "/"
                } else {
                    ""
                }
            );
            let mut args = Vec::new();
            if simulate {
                args.extend(["-c", configuration.as_str()]);
            }
            args.extend(["check-ignore", "--no-index", "--", backup.as_str()]);
            if git::run(checkout, &args).await.is_err() {
                return Err(format!("Parent or candidate ignore rules override nested backup protection: {backup}. Retain an explicit parent-compatible backup ignore rule before review or landing."));
            }
        }
    }
    Ok(())
}

async fn verify_original(root: &Path, snapshot: &Snapshot) -> Result<()> {
    verify_original_with_custody(root, snapshot, &[]).await
}
async fn verify_original_with_custody(
    root: &Path,
    snapshot: &Snapshot,
    custody: &[NestedGitLock],
) -> Result<()> {
    snapshot.root.check()?;
    snapshot.repository.check()?;
    snapshot.administration.check()?;
    if DirectoryIdentity::read(root)? != snapshot.root
        || git::repository(root).await? != snapshot.repository
        || git::administration(root).await? != snapshot.administration
        || git::head(root).await? != snapshot.before
        || git::branch(root).await? != snapshot.branch
    {
        return Err("The parent checkout, branch, revision or Git identity changed after nested review. Review a fresh snapshot; retained work was not replaced.".into());
    }
    if discover_with_custody(root, custody).await? != snapshot.repositories {
        return Err("A nested repository, revision, branch or metadata identity changed. Review a fresh snapshot; no original history was converted.".into());
    }
    Ok(())
}
async fn verify_snapshot_bytes(root: &Path, snapshot: &Snapshot, commit: &str) -> Result<()> {
    for entry in tree(root, commit).await? {
        if entry.mode == "160000" {
            return Err("A frozen nested snapshot still contains an invisible gitlink.".into());
        }
        if snapshot
            .repositories
            .iter()
            .any(|r| entry.path.starts_with(&format!("{}/", r.path)))
        {
            let path = join_relative(root, &entry.path);
            let metadata = std::fs::symlink_metadata(&path).map_err(message)?;
            if entry.mode == "120000" {
                // Git's hash-object follows symlinks. Compare symlink blob bytes separately.
                if !metadata.file_type().is_symlink() {
                    return Err("Nested symlink type changed.".into());
                }
                let expected = git::run(root, &["cat-file", "blob", &entry.object]).await?;
                let actual = std::fs::read_link(&path).map_err(message)?;
                if actual.as_os_str().as_encoded_bytes() != expected.as_bytes() {
                    return Err("Nested symlink target changed.".into());
                }
            } else if !metadata.is_file()
                || git::run(root, &["hash-object", "--no-filters", "--", &entry.path])
                    .await?
                    .trim()
                    != entry.object
            {
                return Err("Nested snapshot bytes changed before consent or landing.".into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                if entry.mode != "120000"
                    && (metadata.permissions().mode() & 0o111 != 0) != (entry.mode == "100755")
                {
                    return Err("Nested executable mode changed before consent or landing.".into());
                }
            }
        }
    }
    Ok(())
}

async fn verify_tree_checkout(root: &Path, commit: &str) -> Result<()> {
    for entry in tree(root, commit).await? {
        verify_entry(root, &entry).await?;
    }
    Ok(())
}
async fn verify_entry(root: &Path, entry: &TreeEntry) -> Result<()> {
    if !matches!(entry.mode.as_str(), "100644" | "100755" | "120000") {
        return Err("An installed candidate has an unsupported mode or gitlink.".into());
    }
    let path = join_relative(root, &entry.path);
    let metadata = std::fs::symlink_metadata(&path).map_err(message)?;
    if entry.mode == "120000" {
        if !metadata.file_type().is_symlink()
            || std::fs::read_link(&path)
                .map_err(message)?
                .as_os_str()
                .as_encoded_bytes()
                != git::run(root, &["cat-file", "blob", &entry.object])
                    .await?
                    .as_bytes()
        {
            return Err("A candidate symlink differs from its recorded blob.".into());
        }
    } else {
        if !metadata.is_file()
            || git::run(root, &["hash-object", "--no-filters", "--", &entry.path])
                .await?
                .trim()
                != entry.object
        {
            return Err("Candidate checkout bytes differ from their recorded blobs.".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if (metadata.permissions().mode() & 0o111 != 0) != (entry.mode == "100755") {
                return Err("A candidate executable mode differs from its recorded tree.".into());
            }
        }
    }
    Ok(())
}

// Faults are keyed by the disposable checkout; concurrent tests never share a process-wide
// environment switch. Each models loss of the caller immediately after a durable effect.
pub(super) fn fault(root: &Path, boundary: &str) -> Result<()> {
    #[cfg(all(test, any(unix, windows)))]
    {
        tests::fault(root, boundary)
    }
    #[cfg(not(all(test, any(unix, windows))))]
    {
        let _ = (root, boundary);
        Ok(())
    }
}
