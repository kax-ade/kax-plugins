use super::*;
use std::sync::Arc;

struct Source {
    workspace: File,
    directory: String,
    stamps: BTreeMap<String, fs_ops::Stamp>,
}

/// Detects source changes without reading asset payloads. The caller must bound
/// concurrent blocking jobs and poll frequency. Errors mean source availability
/// is unknown, never that the captured revision is still current.
#[derive(Clone)]
pub struct SourceWatch(Arc<Source>);

impl SourceWatch {
    pub(super) fn new(
        workspace: &File,
        directory: &str,
        stamps: BTreeMap<String, fs_ops::Stamp>,
    ) -> io::Result<Self> {
        Ok(Self(Arc::new(Source {
            workspace: fs_ops::clone_dir(workspace)?,
            directory: directory.into(),
            stamps,
        })))
    }

    pub(crate) fn captured_directory(&self) -> io::Result<std::path::PathBuf> {
        let root = fs_ops::kernel_path(&self.0.workspace)?;
        Ok(root.join(&self.0.directory))
    }

    /// Compare file identity, length, modification/change timestamps and names
    /// against observations made while capturing. No-follow traversal and the
    /// same entry/file/depth limits also apply to a source that grew afterward.
    /// This metadata hint supplements the exact served-byte revision; it is not
    /// a fresh cryptographic content identity or an atomic filesystem snapshot.
    pub fn changed(&self, cancelled: &AtomicBool) -> io::Result<bool> {
        self.changed_any(&[cancelled])
    }

    /// A source check ends when either its run or its individual request ends.
    pub fn changed_for_request(
        &self,
        run_cancelled: &AtomicBool,
        request_cancelled: &AtomicBool,
    ) -> io::Result<bool> {
        self.changed_any(&[run_cancelled, request_cancelled])
    }

    fn changed_any(&self, cancelled: &[&AtomicBool]) -> io::Result<bool> {
        check_all(cancelled)?;
        let mut root = fs_ops::clone_dir(&self.0.workspace)?;
        for component in relative(&self.0.directory, true)? {
            root = fs_ops::open_dir_at(&root, component)?;
        }
        let mut scan = Scan {
            expected: &self.0.stamps,
            observed: 0,
            entries: 0,
            files: 0,
            cancelled,
        };
        Ok(scan.visit(&root, "", 0)? || scan.observed != self.0.stamps.len())
    }
}

struct Scan<'a> {
    expected: &'a BTreeMap<String, fs_ops::Stamp>,
    observed: usize,
    entries: usize,
    files: usize,
    cancelled: &'a [&'a AtomicBool],
}

impl Scan<'_> {
    fn differs(&mut self, path: &str, stamp: &fs_ops::Stamp) -> bool {
        self.observed += 1;
        self.expected.get(path) != Some(stamp)
    }

    fn visit(&mut self, directory: &File, prefix: &str, depth: usize) -> io::Result<bool> {
        check_all(self.cancelled)?;
        if depth > MAX_DEPTH {
            return Err(invalid("Source directory exceeds the preview depth limit"));
        }
        if self.differs(prefix, &fs_ops::file_stamp(directory)?) {
            return Ok(true);
        }
        let mut names = BTreeSet::new();
        let mut changed = false;
        fs_ops::for_each_dir_entry(directory, |name| {
            check_all(self.cancelled)?;
            self.entries += 1;
            if self.entries > MAX_ENTRIES {
                return Err(invalid("Source directory exceeds the preview entry limit"));
            }
            if name.starts_with('.') {
                return Ok(std::ops::ControlFlow::Continue(()));
            }
            relative(&name, false)?;
            let canonical_name: String = name.nfc().collect();
            if !names.insert(canonical_name.clone()) {
                return Err(invalid("Source names collide after Unicode normalization"));
            }
            let path = format!("{prefix}{canonical_name}");
            if path.len() > 4096 {
                return Err(invalid("Source path exceeds the preview limit"));
            }
            let (file, meta) = fs_ops::open_entry_at(directory, &name)?;
            if meta.is_dir {
                if self.visit(&file, &format!("{path}/"), depth + 1)? {
                    changed = true;
                    return Ok(std::ops::ControlFlow::Break(()));
                }
            } else if meta.is_regular {
                self.files += 1;
                if self.files > MAX_FILES || meta.links != 1 {
                    return Err(invalid("Source no longer satisfies preview file limits"));
                }
                if self.differs(&path, &meta.stamp) {
                    changed = true;
                    return Ok(std::ops::ControlFlow::Break(()));
                }
            } else {
                return Err(invalid("Source contains a special file"));
            }
            Ok(std::ops::ControlFlow::Continue(()))
        })?;
        Ok(changed)
    }
}

fn check_all(cancelled: &[&AtomicBool]) -> io::Result<()> {
    for flag in cancelled {
        check_cancelled(flag)?;
    }
    Ok(())
}
