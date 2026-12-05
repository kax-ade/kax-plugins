//! Read-only request identity. This does not freeze dependencies or sandbox scripts.
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::Read,
    path::PathBuf,
};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::super::fs_ops;
use crate::asset_studio::{StudioError, StudioResult};

const MANIFEST_LIMIT: u64 = 1024 * 1024;
const LOCK_LIMIT: u64 = 8 * 1024 * 1024;
const LOCKS: [&str; 5] = [
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
    "package-lock.json",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Manager {
    Pnpm,
    Yarn,
    Bun,
    Npm,
}
impl Manager {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Bun => "bun",
            Self::Npm => "npm",
        }
    }
    pub(crate) fn args(self) -> &'static [&'static str] {
        match self {
            Self::Yarn => &["build"],
            _ => &["run", "build"],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub manager: Manager,
    pub executable: PathBuf,
    executable_stamp: [i128; 7],
    pub path: OsString,
    pub directory: String,
    pub entry: String,
    script: String,
    fingerprint: String,
}
impl Plan {
    pub(crate) fn inspect(
        root: &File,
        directory: &str,
        entry: &str,
        tool_path: &OsStr,
    ) -> StudioResult<Self> {
        super::super::snapshot::relative(directory, true).map_err(invalid)?;
        super::super::snapshot::relative(entry, false).map_err(invalid)?;
        if !entry.to_ascii_lowercase().ends_with(".html") {
            return Err(invalid("Choose an HTML entry in the built directory"));
        }
        let manifest = read(root, "package.json", MANIFEST_LIMIT)?
            .ok_or_else(|| invalid("This workspace has no package.json"))?;
        let package: Value = serde_json::from_slice(&manifest)
            .map_err(|_| invalid("package.json must contain valid JSON"))?;
        let script = package["scripts"]["build"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 4096 && !s.contains('\0'))
            .ok_or_else(|| invalid("Add a build script to package.json before building"))?
            .to_owned();
        let mut hash = Sha256::new();
        hash.update(b"cadre-web-build-request-v1\0");
        fingerprint_field(&mut hash, "package.json", Some(&manifest));
        let mut manager = None;
        for (index, name) in LOCKS.iter().enumerate() {
            let bytes = read(root, name, LOCK_LIMIT)?;
            fingerprint_field(&mut hash, name, bytes.as_deref());
            if bytes.is_some() && manager.is_none() {
                manager = Some(match index {
                    0 => Manager::Pnpm,
                    1 => Manager::Yarn,
                    2 | 3 => Manager::Bun,
                    _ => Manager::Npm,
                });
            }
        }
        let manager = manager.unwrap_or(Manager::Npm);
        // Neither an empty PATH component nor a relative directory implicitly
        // grants the workspace a package-manager executable before confirmation.
        let directories: Vec<_> = std::env::split_paths(tool_path)
            .filter(|path| path.is_absolute())
            .collect();
        let path = std::env::join_paths(&directories)
            .map_err(|_| invalid("The build tool PATH is invalid"))?;
        let executable = directories
            .iter()
            .flat_map(|directory| {
                #[cfg(windows)]
                let names = [
                    format!("{}.cmd", manager.name()),
                    format!("{}.exe", manager.name()),
                    manager.name().to_owned(),
                ];
                #[cfg(not(windows))]
                let names = [manager.name().to_owned()];
                names
                    .into_iter()
                    .filter_map(move |name| directory.join(name).canonicalize().ok())
            })
            .find(|candidate| {
                candidate.metadata().is_ok_and(|m| {
                    #[cfg(unix)]
                    {
                        m.is_file() && m.mode() & 0o111 != 0
                    }
                    #[cfg(not(unix))]
                    {
                        m.is_file()
                    }
                })
            })
            .ok_or_else(|| {
                StudioError::recoverable(
                    "BUILD_TOOL_MISSING",
                    format!("Install {} on this machine's PATH before building. Cadre does not install dependencies here.", manager.name()),
                )
            })?;
        let executable_stamp = {
            #[cfg(unix)]
            {
                let metadata = executable.metadata().map_err(invalid)?;
                [
                    i128::from(metadata.dev()),
                    i128::from(metadata.ino()),
                    i128::from(metadata.len()),
                    i128::from(metadata.mtime()),
                    i128::from(metadata.mtime_nsec()),
                    i128::from(metadata.ctime()),
                    i128::from(metadata.ctime_nsec()),
                ]
            }
            #[cfg(windows)]
            {
                let (file, id) = cadre_daemon_support::win_fs::open_entry_nofollow(&executable)
                    .map_err(invalid)?;
                let (last_write, change) =
                    cadre_daemon_support::win_fs::file_basic_timestamps(&file).map_err(invalid)?;
                [
                    i128::from(id.volume),
                    i128::from(id.file_id),
                    i128::from(id.size),
                    i128::from(last_write.div_euclid(10_000_000)),
                    i128::from(last_write.rem_euclid(10_000_000)) * 100,
                    i128::from(change.div_euclid(10_000_000)),
                    i128::from(change.rem_euclid(10_000_000)) * 100,
                ]
            }
        };
        Ok(Self {
            manager,
            executable,
            executable_stamp,
            path,
            directory: directory.into(),
            entry: entry.into(),
            script,
            fingerprint: hash
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        })
    }

    pub(crate) fn review(&self) -> Value {
        json!({"command":format!("{} {}",self.manager.name(),self.manager.args().join(" ")),
            "script":self.script,"executable":self.executable,
            "directory":self.directory,"entry":self.entry,"fingerprint":self.fingerprint})
    }

    pub(crate) fn recheck(&self, root: &File) -> StudioResult<()> {
        let current = Self::inspect(root, &self.directory, &self.entry, &self.path)?;
        if current != *self {
            return Err(StudioError::recoverable(
                "BUILD_REVIEW_CHANGED",
                "The manifest, lockfiles or build tool changed. Review the build again.",
            ));
        }
        Ok(())
    }
}

fn fingerprint_field(hash: &mut Sha256, name: &str, bytes: Option<&[u8]>) {
    hash.update((name.len() as u64).to_le_bytes());
    hash.update(name.as_bytes());
    hash.update([u8::from(bytes.is_some())]);
    if let Some(bytes) = bytes {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
}

fn read(root: &File, name: &str, limit: u64) -> StudioResult<Option<Vec<u8>>> {
    let (file, meta) = match fs_ops::open_entry_at(root, name) {
        Ok(pair) => pair,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(invalid(error)),
    };
    if !meta.is_regular || meta.links != 1 || meta.size > limit {
        return Err(invalid(
            "Build metadata must be bounded regular files without links",
        ));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(invalid)?;
    if bytes.len() as u64 > limit {
        return Err(invalid("Build metadata exceeds its byte limit"));
    }
    Ok(Some(bytes))
}

pub(crate) fn invalid(error: impl std::fmt::Display) -> StudioError {
    StudioError::recoverable("BUILD_UNAVAILABLE", error.to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn fixture() -> (tempfile::TempDir, File, OsString) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("package.json"),
            r#"{"scripts":{"build":"node build.mjs"}}"#,
        )
        .unwrap();
        let tools = directory.path().join("tools");
        std::fs::create_dir(&tools).unwrap();
        for name in ["npm", "pnpm", "yarn", "bun"] {
            let path = tools.join(name);
            std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let root = File::open(directory.path()).unwrap();
        (directory, root, tools.into_os_string())
    }
    #[test]
    fn inspect_is_read_only_and_uses_fixed_manager_precedence() {
        let (directory, root, path) = fixture();
        let inspect = || Plan::inspect(&root, "dist", "index.html", &path).unwrap();
        assert_eq!(inspect().manager, Manager::Npm);
        for (name, manager) in [
            ("bun.lock", Manager::Bun),
            ("yarn.lock", Manager::Yarn),
            ("pnpm-lock.yaml", Manager::Pnpm),
        ] {
            std::fs::write(directory.path().join(name), "lock").unwrap();
            let plan = inspect();
            assert_eq!(plan.manager, manager);
            assert_eq!(
                plan.manager.args(),
                if manager == Manager::Yarn {
                    &["build"][..]
                } else {
                    &["run", "build"][..]
                }
            );
            plan.recheck(&root).unwrap();
        }
        assert!(!directory.path().join("dist").exists());
    }
    #[test]
    fn changed_manifest_lock_presence_and_tool_identity_refuse_the_quote() {
        let (directory, root, path) = fixture();
        let plan = Plan::inspect(&root, "dist", "index.html", &path).unwrap();
        std::fs::write(directory.path().join("package-lock.json"), "new lock").unwrap();
        assert_eq!(
            plan.recheck(&root).unwrap_err().code,
            "BUILD_REVIEW_CHANGED"
        );
        let plan = Plan::inspect(&root, "dist", "index.html", &path).unwrap();
        std::fs::write(
            directory.path().join("package.json"),
            r#"{"scripts":{"build":"node changed.mjs"}}"#,
        )
        .unwrap();
        assert_eq!(
            plan.recheck(&root).unwrap_err().code,
            "BUILD_REVIEW_CHANGED"
        );
        let plan = Plan::inspect(&root, "dist", "index.html", &path).unwrap();
        std::fs::write(directory.path().join("tools/npm"), "#!/bin/sh\nexit 12\n").unwrap();
        assert_eq!(
            plan.recheck(&root).unwrap_err().code,
            "BUILD_REVIEW_CHANGED"
        );
    }
    #[test]
    fn refuses_links_traversal_oversized_metadata_and_implicit_cwd_tools() {
        let (directory, root, path) = fixture();
        assert!(Plan::inspect(&root, "../dist", "index.html", &path).is_err());
        assert!(Plan::inspect(&root, "dist", "../index.html", &path).is_err());
        assert!(Plan::inspect(&root, "dist", "index.html", OsStr::new(":tools:.")).is_err());
        symlink("package.json", directory.path().join("pnpm-lock.yaml")).unwrap();
        assert!(Plan::inspect(&root, "dist", "index.html", &path).is_err());
        std::fs::remove_file(directory.path().join("pnpm-lock.yaml")).unwrap();
        File::create(directory.path().join("yarn.lock"))
            .unwrap()
            .set_len(LOCK_LIMIT + 1)
            .unwrap();
        assert!(Plan::inspect(&root, "dist", "index.html", &path).is_err());
    }
}
