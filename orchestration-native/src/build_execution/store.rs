use super::model::{Record, Result, MAX_BYTES, MAX_RUNS};
use std::fs::{File, OpenOptions};
use std::io::Read as _;
#[cfg(unix)]
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

// Release the owned flock explicitly before closing its last parent handle. A concurrent
// fork can briefly inherit the open-file description even when the descriptor is CLOEXEC.
// Such a child must not keep a retired scheduler's authority locked until its own exit.
struct RuntimeLock(File);
impl Drop for RuntimeLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}
#[derive(Clone)]
pub struct Store {
    directory: PathBuf,
    identity: crate::coordinator::DirectoryIdentity,
    _runtime: Arc<RuntimeLock>,
}
impl Store {
    /// One OS-user authority lock covers every execution record, including across daemon roots.
    /// It proves scheduler exclusivity, never old child-process shutdown.
    pub fn open(directory: &Path) -> Result<Self> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        builder.create(directory).map_err(error)?;
        if !std::fs::symlink_metadata(directory)
            .map_err(error)?
            .is_dir()
        {
            return Err("Build execution authority must be a real private directory.".into());
        }
        let directory = private_dir_canonical(directory)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        secure(&mut options);
        let lock = options
            .open(directory.join("runtime.lock"))
            .map_err(error)?;
        private(&lock, false)?;
        lock.try_lock().map_err(|_| {
            "Another scheduler owns this build authority; no process was recovered.".to_string()
        })?;
        Ok(Self {
            identity: crate::coordinator::DirectoryIdentity::read(&directory)?,
            directory,
            _runtime: Arc::new(RuntimeLock(lock)),
        })
    }
    pub fn list(&self) -> Result<Vec<Record>> {
        self.identity.check()?;
        let mut records = vec![];
        for entry in std::fs::read_dir(&self.directory).map_err(error)? {
            let entry = entry.map_err(error)?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                return Err("Unknown execution authority entry.".into());
            };
            if !name.ends_with(".json") {
                continue;
            }
            let id = Uuid::parse_str(name.trim_end_matches(".json")).map_err(error)?;
            if name != format!("{id}.json") || records.len() >= MAX_RUNS {
                return Err("Build execution capacity or record-name validation failed.".into());
            }
            records.push(self.read(id)?);
        }
        records.sort_by_key(|record| record.id);
        Ok(records)
    }
    pub fn read(&self, id: Uuid) -> Result<Record> {
        self.identity.check()?;
        let mut options = OpenOptions::new();
        options.read(true);
        secure(&mut options);
        let file = options
            .open(self.directory.join(format!("{id}.json")))
            .map_err(error)?;
        private(&file, false)?;
        let mut bytes = vec![];
        file.take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(error)?;
        if bytes.len() > MAX_BYTES {
            return Err("Build execution record exceeds its retained bound.".into());
        }
        let record: Record = serde_json::from_slice(&bytes).map_err(error)?;
        if record.id != id {
            return Err("Build execution filename and identity disagree.".into());
        }
        record.validate()?;
        Ok(record)
    }
    /// Caller holds the runtime's serial mutation guard. Every asynchronous result is also fenced
    /// against the on-disk revision; a late completion cannot overwrite Stop or another decision.
    pub fn save(&self, record: &Record, expected: Option<u64>) -> Result<()> {
        self.identity.check()?;
        record.validate()?;
        let path = self.directory.join(format!("{}.json", record.id));
        match expected {
            Some(revision) => {
                if self.read(record.id)?.revision != revision || record.revision <= revision {
                    return Err("This build changed; refresh before acting.".into());
                }
            }
            None => {
                if path.exists() || self.list()?.len() >= MAX_RUNS {
                    return Err(
                        "Build execution record already exists or capacity was reached.".into(),
                    );
                }
            }
        }
        let bytes = serde_json::to_vec(record).map_err(error)?;
        if bytes.len() > MAX_BYTES {
            return Err("Build execution record is full; no work was removed.".into());
        }
        #[cfg(unix)]
        {
            let mut temp = tempfile::NamedTempFile::new_in(&self.directory).map_err(error)?;
            use std::os::unix::fs::PermissionsExt as _;
            temp.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(error)?;
            temp.write_all(&bytes).map_err(error)?;
            temp.as_file().sync_all().map_err(error)?;
            self.identity.check()?;
            temp.persist(path).map_err(|e| error(e.error))?;
            File::open(&self.directory).and_then(|dir| dir.sync_all()).map_err(|e| format!("Build record replaced but directory durability is uncertain. Refresh without replaying execution: {e}"))?;
        }
        #[cfg(windows)]
        {
            self.identity.check()?;
            let name = path
                .file_name()
                .ok_or("Missing build execution record filename.")?;
            cadre_daemon_support::win_fs::write_atomic(
                &self.directory,
                Path::new(name),
                &bytes,
                true,
            )
            .map_err(error)?;
        }
        Ok(())
    }
}
fn secure(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
}
fn private_dir_canonical(path: &Path) -> Result<PathBuf> {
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
    let dir = options.open(path).map_err(error)?;
    private(&dir, true)?;
    #[cfg(windows)]
    {
        cadre_daemon_support::win_fs::final_path(&dir).map_err(error)
    }
    #[cfg(not(windows))]
    {
        path.canonicalize().map_err(error)
    }
}
fn private(file: &File, directory: bool) -> Result<()> {
    let metadata = file.metadata().map_err(error)?;
    if if directory {
        !metadata.is_dir()
    } else {
        !metadata.is_file()
    } {
        return Err("Build authority must use real files/directories.".into());
    }
    #[cfg(windows)]
    {
        let id = cadre_daemon_support::win_fs::handle_identity(file).map_err(error)?;
        if id.is_reparse_point {
            return Err("Build authority must not use reparse points.".into());
        }
        if !directory {
            cadre_daemon_support::win_fs::ensure_disk_file(file).map_err(error)?;
            if id.is_dir || id.links != 1 {
                return Err("Build authority must use real regular files without links.".into());
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        if metadata.permissions().mode() & 0o077 != 0
            || metadata.uid() != rustix::process::geteuid().as_raw()
            || !directory && metadata.nlink() != 1
        {
            return Err(
                "Build authority must belong privately to this OS user, without file links.".into(),
            );
        }
    }
    Ok(())
}
pub fn error(value: impl std::fmt::Display) -> String {
    value.to_string()
}

#[cfg(test)]
mod runtime_lock_tests {
    use super::*;

    #[test]
    fn retiring_runtime_explicitly_unlocks_a_duplicated_open_file_description() {
        let root = tempfile::tempdir().unwrap();
        let authority = root.path().join("private");
        let store = Store::open(&authority).unwrap();
        // try_clone shares the same open-file description, as an inherited fork descriptor
        // would, without running unsafe post-fork code in the threaded test process.
        let inherited = store._runtime.0.try_clone().unwrap();
        drop(store);
        let next = Store::open(&authority)
            .expect("a duplicated descriptor retained retired runtime authority");
        drop(next);
        drop(inherited);
    }
}
