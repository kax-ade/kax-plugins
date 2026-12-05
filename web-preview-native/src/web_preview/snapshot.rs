use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization as _;

use super::fs_ops::{self, EntryRef};
use crate::touch_controls as touch;

mod source;
pub use source::SourceWatch;

const MAX_FILES: usize = 4096;
const MAX_ENTRIES: usize = 16_384;
const MAX_DEPTH: usize = 32;
const MAX_FILE: u64 = 128 * 1024 * 1024;
const MAX_TOTAL: u64 = 256 * 1024 * 1024;

/// Provenance for the exact bytes served. This is a content identity, not a
/// claim that the project's mutable filesystem was captured atomically.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureInfo {
    pub revision: String,
    pub directory: String,
    pub entry: String,
    pub files: usize,
    pub bytes: u64,
}

#[derive(Clone)]
pub(super) struct Asset {
    pub slot: String,
    pub bytes: u64,
    pub digest: String,
}

/// Private temporary files plus a closed set of public asset names. The root
/// and every source component are opened relative to pinned directory handles.
pub struct Capture {
    pub(super) assets: BTreeMap<String, Asset>,
    pub(super) root: File,
    pub(super) info: CaptureInfo,
    source: SourceWatch,
    _directory: tempfile::TempDir,
}

impl Capture {
    /// Capture an explicitly chosen built directory in an already authorized
    /// workspace directory handle. The caller must pin and authorize this exact
    /// handle, not authorize a pathname and reopen it afterward. The policy
    /// callback must authorize every pinned descendant before it is read. Blocking I/O:
    /// use a bounded blocking job, with cancellation.
    /// Hidden entries are excluded. Symlinks, hard links, devices, oversized
    /// trees and malformed paths fail the entire capture.
    pub fn create(
        workspace: &File,
        directory: &str,
        entry: &str,
        cancelled: &AtomicBool,
        authorize: &dyn Fn(EntryRef<'_>) -> io::Result<()>,
    ) -> io::Result<Self> {
        Self::capture_entries(
            workspace, directory, entry, cancelled, false, MAX_TOTAL, authorize,
        )
    }

    /// A Godot project uses the same confined, bounded source custody. It is
    /// captured as data here; only a separately confirmed operation executes it.
    pub(super) fn project(
        workspace: &File,
        directory: &str,
        cancelled: &AtomicBool,
    ) -> io::Result<Self> {
        let check = confined_entry_check(workspace)?;
        Self::capture_entries(
            workspace,
            directory,
            "project.godot",
            cancelled,
            true,
            MAX_TOTAL,
            &check,
        )
    }

    fn capture_entries(
        workspace: &File,
        directory: &str,
        entry: &str,
        cancelled: &AtomicBool,
        project: bool,
        max_total_bytes: u64,
        authorize: &dyn Fn(EntryRef<'_>) -> io::Result<()>,
    ) -> io::Result<Self> {
        check_cancelled(cancelled)?;
        let components = relative(directory, true)?;
        relative(entry, false)?;
        if !project && !entry.to_ascii_lowercase().ends_with(".html") {
            return Err(invalid("Choose an HTML entry in the built directory"));
        }
        if !fs_ops::is_directory(workspace)? {
            return Err(invalid(
                "Authorization must supply an open workspace directory",
            ));
        }
        let mut source = fs_ops::clone_dir(workspace)?;
        authorize(fs_ops::entry_ref(&source))?;
        for component in components {
            source = fs_ops::open_dir_at(&source, component)?;
            authorize(fs_ops::entry_ref(&source))?;
        }
        let temporary = tempfile::Builder::new()
            .prefix("cadre-web-preview-")
            .tempdir()?;
        let root = fs_ops::open_dir_nofollow(temporary.path())?;
        let mut builder = Builder {
            root: &root,
            assets: BTreeMap::new(),
            bytes: 0,
            max_total_bytes,
            entries: 0,
            sources: BTreeMap::new(),
            cancelled,
            authorize,
        };
        builder.visit(&source, "", 0)?;
        if !builder.assets.contains_key(entry) {
            return Err(invalid(
                "The built directory does not contain that HTML entry",
            ));
        }
        if !project {
            builder.apply_touch_controls(entry)?;
        }
        builder.bytes = builder.assets.values().map(|asset| asset.bytes).sum();
        if builder.bytes > MAX_TOTAL {
            return Err(invalid("Preview capture exceeds its byte limit"));
        }
        let mut hash = Sha256::new();
        // Length-prefix names and fields to make the content identity unambiguous.
        hash.update(b"cadre-static-preview-v1\0");
        hash.update((entry.len() as u64).to_le_bytes());
        hash.update(entry.as_bytes());
        for (name, asset) in &builder.assets {
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name.as_bytes());
            hash.update(asset.bytes.to_le_bytes());
            hash.update(asset.digest.as_bytes());
        }
        check_cancelled(cancelled)?;
        let info = CaptureInfo {
            revision: hash
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
            directory: directory.into(),
            entry: entry.to_owned(),
            files: builder.assets.len(),
            bytes: builder.bytes,
        };
        let source = SourceWatch::new(workspace, directory, builder.sources)?;
        let assets = builder.assets;
        Ok(Self {
            assets,
            root,
            info,
            source,
            _directory: temporary,
        })
    }

    /// Copy the already frozen generated slots; never re-read mutable source.
    pub(crate) fn duplicate(&self) -> io::Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix("cadre-web-frozen-")
            .tempdir()?;
        let root = fs_ops::open_dir_nofollow(directory.path())?;
        for asset in self.assets.values() {
            let mut output = fs_ops::create_file_excl_at(&root, &asset.slot)?;
            if io::copy(&mut self.open(asset)?, &mut output)? != asset.bytes {
                return Err(invalid("Frozen capture changed"));
            }
        }
        Ok(Self {
            assets: self.assets.clone(),
            root,
            info: self.info.clone(),
            source: self.source.clone(),
            _directory: directory,
        })
    }

    pub fn info(&self) -> &CaptureInfo {
        &self.info
    }

    pub(super) fn read_named(&self, name: &str, maximum: u64) -> io::Result<Option<Vec<u8>>> {
        let Some(asset) = self.assets.get(name) else {
            return Ok(None);
        };
        if asset.bytes > maximum {
            return Err(invalid("The project descriptor exceeds its byte limit"));
        }
        let mut bytes = Vec::new();
        self.open(asset)?
            .take(maximum + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > maximum {
            return Err(invalid("The project descriptor exceeds its byte limit"));
        }
        Ok(Some(bytes))
    }

    /// Materialize only captured bytes into a new private tree. Godot may mutate
    /// this execution copy; it never receives a path to the authorized source.
    pub(super) fn materialize(
        &self,
        destination: &std::path::Path,
        cancelled: &AtomicBool,
    ) -> io::Result<()> {
        for (name, asset) in &self.assets {
            check_cancelled(cancelled)?;
            let path = destination.join(name);
            std::fs::create_dir_all(path.parent().unwrap())?;
            let mut output = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)?;
            io::copy(&mut self.open(asset)?, &mut output)?;
        }
        Ok(())
    }

    /// Bounded metadata checks for changes to the captured source. This never
    /// changes served bytes and does not claim an atomic filesystem snapshot.
    pub fn source_watch(&self) -> SourceWatch {
        self.source.clone()
    }

    pub(super) fn open(&self, asset: &Asset) -> io::Result<File> {
        // Independent opens, not dup/try_clone: concurrent ranges must not share
        // a seek cursor. Slots are generated integers in a private directory.
        fs_ops::open_file_read_at(&self.root, &asset.slot)
    }
}

/// Retained daemon-owned sources have no live grant, but must stay within their pinned root.
#[cfg(unix)]
pub(crate) fn confined_entry_check(
    root: &File,
) -> io::Result<impl for<'fd> Fn(EntryRef<'fd>) -> io::Result<()> + '_> {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::Path};
    let path = rustix::fs::getpath(root)?;
    Ok(move |entry: EntryRef<'_>| {
        let entry_path = rustix::fs::getpath(entry)?;
        if rustix::fs::getpath(root)? != path
            || !Path::new(OsStr::from_bytes(entry_path.as_bytes()))
                .starts_with(OsStr::from_bytes(path.as_bytes()))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "preview entry left its pinned source",
            ));
        }
        Ok(())
    })
}

/// Retained daemon-owned sources have no live grant, but must stay within their pinned root.
#[cfg(windows)]
pub(crate) fn confined_entry_check(
    root: &File,
) -> io::Result<impl for<'fd> Fn(EntryRef<'fd>) -> io::Result<()> + '_> {
    let path = cadre_daemon_support::win_fs::final_path(root)?;
    Ok(move |entry: EntryRef<'_>| {
        let entry_path = cadre_daemon_support::win_fs::final_path(entry)?;
        if cadre_daemon_support::win_fs::final_path(root)? != path || !entry_path.starts_with(&path)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "preview entry left its pinned source",
            ));
        }
        Ok(())
    })
}

struct Builder<'a> {
    root: &'a File,
    assets: BTreeMap<String, Asset>,
    bytes: u64,
    max_total_bytes: u64,
    entries: usize,
    sources: BTreeMap<String, fs_ops::Stamp>,
    cancelled: &'a AtomicBool,
    authorize: &'a dyn Fn(EntryRef<'_>) -> io::Result<()>,
}

impl Builder<'_> {
    fn apply_touch_controls(&mut self, entry: &str) -> io::Result<()> {
        let Some(layout) = self.read_asset(touch::LAYOUT, touch::MAX_LAYOUT)? else {
            return Ok(());
        };
        if self
            .assets
            .keys()
            .any(|path| path.eq_ignore_ascii_case(touch::SCRIPT) && path != touch::SCRIPT)
        {
            return Err(invalid(
                "Touch runtime filename conflicts with an existing output entry.",
            ));
        }
        let words = self.read_asset(touch::WORDS, touch::MAX_WORDS)?;
        let html = self
            .read_asset(entry, touch::MAX_HTML)?
            .ok_or_else(|| invalid("The built directory does not contain that HTML entry"))?;
        let existing = self.read_asset(touch::SCRIPT, 128 * 1024)?;
        let patch = touch::prepare(&layout, words.as_deref(), &html, entry, existing.as_deref())?;
        if let Some(asset) = self.assets.get_mut(entry) {
            replace_asset(self.root, asset, &patch.html)?;
        }
        if let Some(asset) = self.assets.get_mut(touch::SCRIPT) {
            replace_asset(self.root, asset, &patch.script)?;
        } else {
            if self.assets.len() >= MAX_FILES {
                return Err(invalid("Touch runtime exceeds the 4096-file limit"));
            }
            let slot = self.assets.len().to_string();
            write_new_asset(self.root, &slot, &patch.script)?;
            self.assets.insert(
                touch::SCRIPT.into(),
                Asset {
                    slot,
                    bytes: patch.script.len() as u64,
                    digest: digest(&patch.script),
                },
            );
        }
        Ok(())
    }

    fn read_asset(&self, path: &str, maximum: u64) -> io::Result<Option<Vec<u8>>> {
        let Some(asset) = self.assets.get(path) else {
            return Ok(None);
        };
        if asset.bytes > maximum {
            return Err(invalid("A touch controls asset exceeds its size limit"));
        }
        let mut input = fs_ops::open_file_read_at(self.root, &asset.slot)?;
        let mut bytes = Vec::with_capacity(asset.bytes as usize);
        input.read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }

    fn visit(&mut self, directory: &File, prefix: &str, depth: usize) -> io::Result<()> {
        if depth > MAX_DEPTH {
            return Err(invalid("The built directory is too deeply nested"));
        }
        self.sources
            .insert(prefix.into(), fs_ops::file_stamp(directory)?);
        let mut names = BTreeSet::new();
        fs_ops::for_each_dir_entry(directory, |name| {
            check_cancelled(self.cancelled)?;
            self.entries += 1;
            if self.entries > MAX_ENTRIES {
                return Err(invalid("Too many directory entries"));
            }
            if name.starts_with('.') {
                return Ok(std::ops::ControlFlow::Continue(()));
            }
            relative(&name, false)?;
            if matches!(name.as_str(), "node_modules" | "target" | "vendor") {
                return Err(invalid(
                    "Choose a built output directory without dependency trees",
                ));
            }
            let canonical_name: String = name.nfc().collect();
            if !names.insert(canonical_name.clone()) {
                return Err(invalid("Asset names collide after Unicode normalization"));
            }
            let path = format!("{prefix}{canonical_name}");
            if path.len() > 4096 {
                return Err(invalid("Asset path is too long"));
            }
            let (mut file, meta) = fs_ops::open_entry_at(directory, &name)?;
            (self.authorize)(fs_ops::entry_ref(&file))?;
            if meta.is_dir {
                self.visit(&file, &format!("{path}/"), depth + 1)?;
            } else if meta.is_regular {
                if meta.links != 1 {
                    return Err(invalid("Hard-linked assets are not supported"));
                }
                self.sources.insert(path.clone(), meta.stamp);
                if meta.size > MAX_FILE {
                    return Err(invalid("A preview asset exceeds 128 MiB"));
                }
                if self.assets.len() >= MAX_FILES {
                    return Err(invalid("Too many preview assets"));
                }
                let slot = self.assets.len().to_string();
                let mut output = fs_ops::create_file_excl_at(self.root, &slot)?;
                let mut hash = Sha256::new();
                let mut bytes = 0;
                // Keep recursive directory traversal's stack bounded even
                // on the blocking pool's default stack at MAX_DEPTH.
                let mut buffer = vec![0u8; 64 * 1024];
                loop {
                    check_cancelled(self.cancelled)?;
                    let count = file.read(&mut buffer)?;
                    if count == 0 {
                        break;
                    }
                    bytes += count as u64;
                    self.bytes += count as u64;
                    if bytes > MAX_FILE || self.bytes > self.max_total_bytes {
                        return Err(invalid("Preview capture exceeds its byte limit"));
                    }
                    hash.update(&buffer[..count]);
                    output.write_all(&buffer[..count])?;
                }
                self.assets.insert(
                    path,
                    Asset {
                        slot,
                        bytes,
                        digest: hash
                            .finalize()
                            .iter()
                            .map(|byte| format!("{byte:02x}"))
                            .collect(),
                    },
                );
            } else {
                return Err(invalid(
                    "Only regular files and directories can be previewed",
                ));
            }
            Ok(std::ops::ControlFlow::Continue(()))
        })?;
        Ok(())
    }
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn write_new_asset(root: &File, slot: &str, bytes: &[u8]) -> io::Result<()> {
    let mut output = fs_ops::create_file_excl_at(root, slot)?;
    output.write_all(bytes)
}

fn replace_asset(root: &File, asset: &mut Asset, bytes: &[u8]) -> io::Result<()> {
    fs_ops::replace_file_at(root, &asset.slot, bytes)?;
    asset.bytes = bytes.len() as u64;
    asset.digest = digest(bytes);
    Ok(())
}

#[cfg(all(test, unix))]
fn validate_opened_asset(observed: &rustix::fs::Stat, opened: &rustix::fs::Stat) -> io::Result<()> {
    use rustix::fs::FileType;
    if observed.st_dev != opened.st_dev || observed.st_ino != opened.st_ino {
        return Err(invalid(
            "An asset changed while its directory entry was opened",
        ));
    }
    if FileType::from_raw_mode(opened.st_mode) == FileType::RegularFile
        && (observed.st_nlink != 1 || opened.st_nlink != 1)
    {
        return Err(invalid("Hard-linked assets are not supported"));
    }
    Ok(())
}

pub(super) fn relative(path: &str, root_allowed: bool) -> io::Result<Vec<&str>> {
    if root_allowed && path == "." {
        return Ok(Vec::new());
    }
    if path.is_empty()
        || path.len() > 4096
        || path.contains(['\\', ':', '\0'])
        || path.chars().any(char::is_control)
    {
        return Err(invalid("Choose a relative path inside the built directory"));
    }
    let parts: Vec<_> = path.split('/').collect();
    // MAX_DEPTH directories followed by one file is a supported public path.
    if parts.len() > MAX_DEPTH + 1 || parts.iter().any(|s| s.is_empty() || s.starts_with('.')) {
        return Err(invalid(
            "Hidden, absolute and traversing paths are not supported",
        ));
    }
    Ok(parts)
}

pub(super) fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
fn check_cancelled(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Ordering::SeqCst) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Preview capture cancelled",
        ))
    } else {
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests;

#[cfg(all(test, windows))]
mod win_tests {
    use super::*;

    #[test]
    fn capture_rejects_ntfs_junction_and_source_watch_detects_edits() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "outside").unwrap();
        let dist = dir.path().join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(dist.join("index.html"), "<h1>game</h1>").unwrap();

        let root_file = fs_ops::open_dir_nofollow(dir.path()).unwrap();
        let capture = Capture::create(
            &root_file,
            "dist",
            "index.html",
            &AtomicBool::new(false),
            &|_| Ok(()),
        )
        .unwrap();
        assert!(!capture.source.changed(&AtomicBool::new(false)).unwrap());

        // Mutating the captured file marks SourceWatch stale while frozen capture stays intact.
        std::fs::write(dist.join("index.html"), "<h1>updated game</h1>").unwrap();
        assert!(capture.source.changed(&AtomicBool::new(false)).unwrap());

        // Adding an NTFS directory junction inside dist must be refused by Capture::create.
        use std::os::windows::process::CommandExt as _;
        let junction = dist.join("linked");
        let status = cadre_process::command("cmd")
            .creation_flags(0x0800_0000)
            .args([
                "/C",
                "mklink",
                "/J",
                &junction.to_string_lossy(),
                &outside.path().to_string_lossy(),
            ])
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J should succeed");
        let err = Capture::create(
            &root_file,
            "dist",
            "index.html",
            &AtomicBool::new(false),
            &|_| Ok(()),
        );
        assert!(err.is_err(), "Capture::create must refuse NTFS junctions");
    }
}
