//! Retained, no-follow handles for a bounded authored values file.
use super::fs_ops;
use super::values::{Binding, MAX_BYTES};
use crate::asset_studio::{StudioError, StudioResult};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
};

fn io(_: impl std::fmt::Display) -> StudioError {
    StudioError::recoverable(
        "VALUES_FILE_UNAVAILABLE",
        "The authored values file could not be accessed safely. Read source again before saving.",
    )
}
fn conflict() -> StudioError {
    StudioError::recoverable(
        "VALUES_CHANGED",
        "The authored values file changed. Rebuild and reload before saving these values.",
    )
}
fn same(a: &fs_ops::Stamp, b: &fs_ops::Stamp) -> bool {
    a == b
}
pub fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub struct SourceFile {
    parent: File,
    ancestors: Vec<fs_ops::Stamp>,
    path: String,
    name: String,
    stat: fs_ops::Stamp,
    #[cfg(unix)]
    mode: u32,
    pub bytes: Vec<u8>,
}
fn parents(root: &File, path: &str) -> StudioResult<(File, Vec<fs_ops::Stamp>, String)> {
    let mut components: Vec<_> = path.split('/').collect();
    let name = components.pop().ok_or_else(|| io("path"))?.to_owned();
    let mut parent = fs_ops::clone_dir(root).map_err(io)?;
    let mut ancestors = vec![fs_ops::file_stamp(&parent).map_err(io)?];
    for component in components {
        parent = fs_ops::open_dir_at(&parent, component).map_err(io)?;
        ancestors.push(fs_ops::file_stamp(&parent).map_err(io)?);
    }
    Ok((parent, ancestors, name))
}
impl SourceFile {
    pub fn read(root: &File, binding: &Binding) -> StudioResult<Self> {
        binding.checked()?;
        let (parent, ancestors, name) = parents(root, &binding.path)?;
        let (mut file, meta) = fs_ops::open_entry_at(&parent, name.as_str()).map_err(io)?;
        if !meta.is_regular || meta.links != 1 || meta.size > MAX_BYTES {
            return Err(io("file type or size"));
        }
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            file.metadata().map_err(io)?.permissions().mode() & 0o777
        };
        let mut bytes = Vec::new();
        (&mut file)
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        if bytes.len() as u64 > MAX_BYTES
            || !same(&meta.stamp, &fs_ops::file_stamp(&file).map_err(io)?)
        {
            return Err(conflict());
        }
        if hash(&bytes) != binding.version {
            return Err(conflict());
        }
        Ok(Self {
            parent,
            ancestors,
            path: binding.path.clone(),
            name,
            stat: meta.stamp,
            #[cfg(unix)]
            mode,
            bytes,
        })
    }

    /// `before_commit` is the final admission check; cancellation after it can race commit.
    /// Always call `committed` after rename, including when the requester has gone away.
    pub fn replace<G>(
        &self,
        root: &File,
        output: &[u8],
        before_commit: impl FnOnce() -> StudioResult<G>,
        committed: impl FnOnce(),
    ) -> StudioResult<bool> {
        self.replace_with_sync(root, output, before_commit, committed, |parent| {
            fs_ops::sync_dir(parent).is_ok()
        })
    }
    fn replace_with_sync<G>(
        &self,
        root: &File,
        output: &[u8],
        before_commit: impl FnOnce() -> StudioResult<G>,
        committed: impl FnOnce(),
        sync_parent: impl FnOnce(&File) -> bool,
    ) -> StudioResult<bool> {
        if output.len() as u64 > MAX_BYTES {
            return Err(io("size"));
        }
        let temporary = format!(".cadre-values-{}.tmp", uuid::Uuid::new_v4());
        let result = (|| {
            let mut file =
                fs_ops::create_file_excl_at(&self.parent, temporary.as_str()).map_err(io)?;
            file.write_all(output).map_err(io)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(self.mode))
                    .map_err(io)?;
            }
            file.sync_all().map_err(io)?;
            let (_, ancestors, _) = parents(root, &self.path)?;
            if ancestors.len() != self.ancestors.len()
                || ancestors
                    .iter()
                    .zip(&self.ancestors)
                    .any(|(a, b)| a[0] != b[0] || a[1] != b[1])
            {
                return Err(conflict());
            }
            let binding = Binding {
                path: self.path.clone(),
                version: hash(&self.bytes),
            };
            let current = Self::read(root, &binding)?;
            if !same(&current.stat, &self.stat) || current.bytes != self.bytes {
                return Err(conflict());
            }
            let _lifecycle = before_commit()?;
            // The name must still identify the private candidate we actually synced.
            // Nonparticipants can still race this last check and rename; see limitations.
            let (mut candidate, cand_meta) =
                fs_ops::open_entry_at(&self.parent, temporary.as_str()).map_err(io)?;
            if !cand_meta.is_regular
                || cand_meta.links != 1
                || !same(&cand_meta.stamp, &fs_ops::file_stamp(&file).map_err(io)?)
            {
                return Err(conflict());
            }
            let mut checked = Vec::new();
            (&mut candidate)
                .take(MAX_BYTES + 1)
                .read_to_end(&mut checked)
                .map_err(io)?;
            if checked != output
                || !same(
                    &cand_meta.stamp,
                    &fs_ops::file_stamp(&candidate).map_err(io)?,
                )
            {
                return Err(conflict());
            }
            drop(candidate);
            drop(file);
            fs_ops::rename_at(&self.parent, temporary.as_str(), self.name.as_str()).map_err(io)?;
            committed();
            // Rename has committed even when directory synchronization fails.
            Ok(sync_parent(&self.parent))
        })();
        let _ = fs_ops::unlink_at(&self.parent, temporary.as_str());
        result
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn fixture() -> (tempfile::TempDir, File, Binding) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("data")).unwrap();
        std::fs::write(dir.path().join("data/values.json"), b"original").unwrap();
        let root = File::open(dir.path()).unwrap();
        (
            dir,
            root,
            Binding {
                path: "data/values.json".into(),
                version: hash(b"original"),
            },
        )
    }

    #[test]
    fn replacement_preserves_permissions_and_reports_commit_once() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, root, binding) = fixture();
        let path = dir.path().join(&binding.path);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let source = SourceFile::read(&root, &binding).unwrap();
        let committed = AtomicBool::new(false);
        assert!(source
            .replace(
                &root,
                b"edited",
                || Ok(()),
                || {
                    assert!(!committed.swap(true, Ordering::SeqCst));
                }
            )
            .unwrap());
        assert!(committed.load(Ordering::SeqCst));
        assert_eq!(std::fs::read(&path).unwrap(), b"edited");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[test]
    fn changed_bytes_replaced_file_or_parent_refuse_without_commit() {
        for change in ["bytes", "file", "parent"] {
            let (dir, root, binding) = fixture();
            let source = SourceFile::read(&root, &binding).unwrap();
            let path = dir.path().join(&binding.path);
            match change {
                "bytes" => std::fs::write(&path, b"external").unwrap(),
                "file" => {
                    std::fs::remove_file(&path).unwrap();
                    std::fs::write(&path, b"original").unwrap();
                }
                _ => {
                    std::fs::rename(dir.path().join("data"), dir.path().join("old")).unwrap();
                    std::fs::create_dir(dir.path().join("data")).unwrap();
                    std::fs::write(&path, b"original").unwrap();
                }
            }
            assert!(
                source
                    .replace(&root, b"edited", || Ok(()), || panic!("must not commit"))
                    .is_err(),
                "{change}"
            );
            assert_ne!(std::fs::read(&path).unwrap(), b"edited");
        }
    }

    #[test]
    fn cancelled_admission_leaves_source_and_cleans_temporary_file() {
        let (dir, root, binding) = fixture();
        let source = SourceFile::read(&root, &binding).unwrap();
        assert!(source
            .replace(
                &root,
                b"edited",
                || Err::<(), _>(conflict()),
                || panic!("must not commit")
            )
            .is_err());
        assert_eq!(
            std::fs::read(dir.path().join(&binding.path)).unwrap(),
            b"original"
        );
        assert_eq!(
            std::fs::read_dir(dir.path().join("data")).unwrap().count(),
            1
        );
    }

    #[test]
    fn directory_sync_failure_is_committed_with_uncertain_durability() {
        let (dir, root, binding) = fixture();
        let source = SourceFile::read(&root, &binding).unwrap();
        let committed = AtomicBool::new(false);
        let durable = source
            .replace_with_sync(
                &root,
                b"edited",
                || Ok(()),
                || committed.store(true, Ordering::SeqCst),
                |_| false,
            )
            .unwrap();
        assert!(!durable);
        assert!(committed.load(Ordering::SeqCst));
        assert_eq!(
            std::fs::read(dir.path().join(binding.path)).unwrap(),
            b"edited"
        );
    }

    #[test]
    fn substituted_or_modified_candidate_never_replaces_source() {
        use std::os::unix::fs::symlink;
        for action in ["bytes", "file", "symlink", "hardlink"] {
            let (dir, root, binding) = fixture();
            let source = SourceFile::read(&root, &binding).unwrap();
            let changed = source.replace(
                &root,
                b"edited",
                || {
                    let path = std::fs::read_dir(dir.path().join("data"))
                        .unwrap()
                        .map(|e| e.unwrap().path())
                        .find(|p| {
                            p.file_name()
                                .unwrap()
                                .to_string_lossy()
                                .starts_with(".cadre-values-")
                        })
                        .unwrap();
                    match action {
                        "bytes" => std::fs::write(&path, b"forged").unwrap(),
                        "file" => {
                            std::fs::remove_file(&path).unwrap();
                            std::fs::write(&path, b"edited").unwrap();
                        }
                        "symlink" => {
                            std::fs::remove_file(&path).unwrap();
                            symlink("values.json", &path).unwrap();
                        }
                        _ => std::fs::hard_link(&path, dir.path().join("alias")).unwrap(),
                    }
                    Ok(())
                },
                || panic!("substituted candidate committed"),
            );
            assert!(changed.is_err(), "{action}");
            assert_eq!(
                std::fs::read(dir.path().join(binding.path)).unwrap(),
                b"original"
            );
        }
    }

    #[test]
    fn unsafe_types_links_oversize_and_wrong_version_are_refused() {
        use std::os::unix::fs::symlink;
        for kind in [
            "symlink",
            "parent-link",
            "hardlink",
            "fifo",
            "directory",
            "oversize",
            "version",
        ] {
            let (dir, root, mut binding) = fixture();
            let path = dir.path().join(&binding.path);
            match kind {
                "symlink" => {
                    std::fs::rename(&path, dir.path().join("other")).unwrap();
                    symlink("../other", &path).unwrap();
                }
                "parent-link" => {
                    std::fs::rename(dir.path().join("data"), dir.path().join("other")).unwrap();
                    symlink("other", dir.path().join("data")).unwrap();
                }
                "hardlink" => std::fs::hard_link(&path, dir.path().join("other")).unwrap(),
                "fifo" => {
                    std::fs::remove_file(&path).unwrap();
                    assert!(cadre_process::command("mkfifo")
                        .arg(&path)
                        .status()
                        .unwrap()
                        .success());
                }
                "directory" => {
                    std::fs::remove_file(&path).unwrap();
                    std::fs::create_dir(&path).unwrap();
                }
                "oversize" => std::fs::write(&path, vec![0; MAX_BYTES as usize + 1]).unwrap(),
                _ => binding.version = hash(b"wrong"),
            }
            assert!(SourceFile::read(&root, &binding).is_err(), "{kind}");
        }
    }
}

#[cfg(all(test, windows))]
mod win_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn source_file_reads_replaces_detects_conflict_and_refuses_ntfs_junction() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let bytes = br#"{"motion":{"values":{"speed":1}}}"#;
        let path = data_dir.join("values.json");
        std::fs::write(&path, bytes).unwrap();
        let root = fs_ops::open_dir_nofollow(dir.path()).unwrap();
        let binding = Binding {
            path: "data/values.json".into(),
            version: hash(bytes),
        };
        let source = SourceFile::read(&root, &binding).unwrap();
        assert_eq!(source.bytes, bytes);

        // Atomic replacement updates file and invokes committed callback.
        let committed = AtomicBool::new(false);
        let updated = br#"{"motion":{"values":{"speed":2}}}"#;
        source
            .replace(
                &root,
                updated,
                || Ok(()),
                || committed.store(true, Ordering::SeqCst),
            )
            .unwrap();
        assert!(committed.load(Ordering::SeqCst));
        assert_eq!(std::fs::read(&path).unwrap(), updated);

        // Stale SourceFile conflicts cleanly without overwriting.
        let err = source.replace(
            &root,
            br#"{"motion":{"values":{"speed":3}}}"#,
            || Ok(()),
            || {},
        );
        assert!(err.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), updated);

        // Hardlinked target is refused.
        let hard = dir.path().join("other.json");
        std::fs::hard_link(&path, &hard).unwrap();
        let binding2 = Binding {
            path: "data/values.json".into(),
            version: hash(updated),
        };
        assert!(SourceFile::read(&root, &binding2).is_err());
        std::fs::remove_file(&hard).unwrap();

        // Replacing parent directory with an NTFS junction is refused.
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("values.json"), updated).unwrap();
        std::fs::remove_dir_all(&data_dir).unwrap();
        use std::os::windows::process::CommandExt as _;
        let status = cadre_process::command("cmd")
            .creation_flags(0x0800_0000)
            .args([
                "/C",
                "mklink",
                "/J",
                &data_dir.to_string_lossy(),
                &outside.path().to_string_lossy(),
            ])
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J should succeed");
        assert!(SourceFile::read(&root, &binding2).is_err());
    }
}
