use super::*;
use sha2::{Digest as _, Sha256};
use std::fs::{File, OpenOptions};
use std::io::Read as _;
#[cfg(unix)]
use std::io::Write as _;

#[derive(Clone, Debug)]
pub struct Store {
    authority: PathBuf,
    runtime: Uuid,
    _runtime_lock: std::sync::Arc<RuntimeLock>,
}
#[derive(Debug)]
struct RuntimeLock(File);
impl Drop for RuntimeLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}
pub struct Locked {
    pub project: Option<Project>,
    file: PathBuf,
    authority: PathBuf,
    _lock: File,
}
impl Store {
    pub fn open(authority: &Path, runtime: Uuid) -> Result<Self> {
        if runtime.is_nil() {
            return Err("Missing runtime identity.".into());
        }
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        builder.create(authority).map_err(message)?;
        if !std::fs::symlink_metadata(authority)
            .map_err(message)?
            .file_type()
            .is_dir()
        {
            return Err("Coordinator authority must be a real private directory.".into());
        }
        let authority = private_dir_canonical(authority)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        secure(&mut options);
        let runtime_lock = options
            .open(authority.join("runtime.lock"))
            .map_err(message)?;
        private(&runtime_lock, false)?;
        runtime_lock.try_lock().map_err(|_| {
            "Another coordinator runtime owns this authority. No live runtime was recovered."
        })?;
        let worktrees = authority.join("worktrees");
        let builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt as _;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        match builder.create(&worktrees) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(message(e)),
        }
        if !std::fs::symlink_metadata(&worktrees)
            .map_err(message)?
            .is_dir()
        {
            return Err("Coordinator worktrees must use a real private directory.".into());
        }
        private_dir(&worktrees)?;
        Ok(Self {
            authority,
            runtime,
            _runtime_lock: std::sync::Arc::new(RuntimeLock(runtime_lock)),
        })
    }
    pub fn runtime(&self) -> Uuid {
        self.runtime
    }
    pub(crate) fn nested(&self) -> super::nested::Authority {
        // Both native coordinators use sibling thread stores under the daemon's private
        // configuration. Adoption consent/custody must be shared across those stores.
        super::nested::Authority::new(self.authority.parent().unwrap().join("nested-repositories"))
    }
    pub fn worktree(&self, id: Uuid) -> PathBuf {
        self.authority
            .join("worktrees")
            .join(id.simple().to_string())
    }
    /// Map only an exact retained worktree, then revalidate its complete custody record.
    pub fn is_managed_path(&self, path: &Path) -> bool {
        path.starts_with(&self.authority)
    }
    pub fn original_root(&self, worktree: &Path) -> Result<PathBuf> {
        let id = worktree
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| Uuid::parse_str(name).ok())
            .ok_or("Unknown coordinator worktree.")?;
        if self.worktree(id) != worktree {
            return Err("Unknown coordinator worktree.".into());
        }
        for (index, entry) in std::fs::read_dir(&self.authority)
            .map_err(message)?
            .enumerate()
        {
            if index >= 4096 {
                return Err("Coordinator project lookup bound reached.".into());
            }
            let entry = entry.map_err(message)?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.len() != 69
                || !name.ends_with(".json")
                || !name[..64].bytes().all(|b| b.is_ascii_hexdigit())
            {
                continue;
            }
            let mut options = OpenOptions::new();
            options.read(true);
            secure(&mut options);
            let input = options.open(entry.path()).map_err(message)?;
            private(&input, false)?;
            let mut bytes = Vec::new();
            input
                .take((MAX_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
                .map_err(message)?;
            if bytes.len() > MAX_BYTES {
                return Err("Coordinator state exceeds its storage bound.".into());
            }
            let project: Project = serde_json::from_slice(&bytes).map_err(message)?;
            project.validate()?;
            if project
                .threads
                .iter()
                .any(|thread| thread.id == id && thread.worktree == worktree)
            {
                let locked = self.lock(&project.root.canonical)?;
                let retained = locked
                    .project
                    .as_ref()
                    .and_then(|p| p.threads.iter().find(|thread| thread.id == id))
                    .ok_or("Unknown retained thread.")?;
                retained
                    .worktree_identity
                    .as_ref()
                    .ok_or("Worktree identity requires recovery.")?
                    .check()?;
                return Ok(project.root.canonical);
            }
        }
        Err("Unknown coordinator worktree.".into())
    }
    pub fn lock(&self, root: &Path) -> Result<Locked> {
        let canonical = root.canonicalize().map_err(message)?;
        let key: String = Sha256::digest(canonical.as_os_str().as_encoded_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let file = self.authority.join(format!("{key}.json"));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        secure(&mut options);
        let lock = options
            .open(self.authority.join(format!("{key}.lock")))
            .map_err(message)?;
        private(&lock, false)?;
        lock.try_lock().map_err(|_| {
            "This project has another coordinator operation running. Retry after it settles."
        })?;
        let mut read = OpenOptions::new();
        read.read(true);
        secure(&mut read);
        let project = match read.open(&file) {
            Ok(input) => {
                private(&input, false)?;
                let mut bytes = Vec::new();
                input
                    .take((MAX_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)
                    .map_err(message)?;
                if bytes.len() > MAX_BYTES {
                    return Err("Coordinator state exceeds its storage bound.".into());
                }
                let mut p: Project = serde_json::from_slice(&bytes)
                    .map_err(|_| "Coordinator state could not be read; it was retained.")?;
                p.validate()?;
                p.root.check()?;
                p.repository.check()?;
                for thread in &p.threads {
                    if thread.worktree != self.worktree(thread.id)
                        || thread.repository != p.repository
                        || thread
                            .worktree_identity
                            .as_ref()
                            .is_some_and(|identity| identity.canonical != thread.worktree)
                    {
                        return Err(
                            "Coordinator worktree custody changed; records were retained.".into(),
                        );
                    }
                }
                if p.root.canonical != canonical {
                    return Err("Coordinator root identity changed.".into());
                }
                if p.runtime != self.runtime {
                    for thread in &mut p.threads {
                        if matches!(
                            thread.phase,
                            Phase::Preparing
                                | Phase::Dispatching
                                | Phase::Working
                                | Phase::Checkpointing
                        ) {
                            thread.phase = Phase::RecoveryRequired;
                            thread.error = Some("The previous daemon stopped during an operation. No input was resent. Stop and checkpoint before continuing.".into());
                            thread.change()?;
                        }
                    }
                    // Recovery is not permission to execute anything. Publication is the caller's.
                    p.runtime = self.runtime;
                }
                Some(p)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(message(e)),
        };
        Ok(Locked {
            project,
            file,
            authority: self.authority.clone(),
            _lock: lock,
        })
    }
}
impl Locked {
    pub fn save(&self) -> Result<()> {
        let project = self.project.as_ref().ok_or("Missing project state.")?;
        project.validate()?;
        let bytes = serde_json::to_vec(project).map_err(message)?;
        if bytes.len() > MAX_BYTES {
            return Err("Coordinator storage bound reached; no record was discarded.".into());
        }
        #[cfg(unix)]
        {
            let mut tmp = tempfile::NamedTempFile::new_in(&self.authority).map_err(message)?;
            use std::os::unix::fs::PermissionsExt as _;
            tmp.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(message)?;
            tmp.write_all(&bytes).map_err(message)?;
            tmp.as_file().sync_all().map_err(message)?;
            tmp.persist(&self.file).map_err(|e| message(e.error))?;
            File::open(&self.authority)
                .and_then(|f| f.sync_all())
                .map_err(|e| {
                    format!("State replaced but directory durability is uncertain; refresh before retrying: {e}")
                })?;
        }
        #[cfg(windows)]
        {
            let name = self
                .file
                .file_name()
                .ok_or("Missing coordinator state filename.")?;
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
}
impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self._lock.unlock();
    }
}
pub(super) fn secure(_options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        _options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        _options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
}
pub(super) fn private_dir_canonical(path: &Path) -> Result<PathBuf> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    secure(&mut options);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let dir = options.open(path).map_err(message)?;
    private(&dir, true)?;
    #[cfg(windows)]
    {
        cadre_daemon_support::win_fs::final_path(&dir).map_err(message)
    }
    #[cfg(not(windows))]
    {
        path.canonicalize().map_err(message)
    }
}
pub(super) fn private_dir(path: &Path) -> Result<()> {
    private_dir_canonical(path).map(|_| ())
}
pub(super) fn private(file: &File, directory: bool) -> Result<()> {
    let m = file.metadata().map_err(message)?;
    if if directory { !m.is_dir() } else { !m.is_file() } {
        return Err("Coordinator state must be a regular private file/directory.".into());
    }
    #[cfg(windows)]
    {
        let id = cadre_daemon_support::win_fs::handle_identity(file).map_err(message)?;
        if id.is_reparse_point {
            return Err("Coordinator state must not use reparse points.".into());
        }
        if !directory {
            cadre_daemon_support::win_fs::ensure_disk_file(file).map_err(message)?;
            if id.is_dir || id.links != 1 {
                return Err(
                    "Coordinator state must be a regular private file without links.".into(),
                );
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        if m.permissions().mode() & 0o077 != 0 || m.uid() != rustix::process::geteuid().as_raw() {
            return Err(
                "Coordinator authority and records must belong privately to this OS user.".into(),
            );
        }
    }
    Ok(())
}
