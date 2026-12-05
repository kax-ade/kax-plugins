//! Machine-local Blender choice. Discovery inspects files; only explicit select probes a program.
use super::{error, hash, io, receipts, StudioResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
const MAX_CHOICE: usize = 8192;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    executable: String,
    version: String,
    identity: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: u8,
    nonce: String,
    choice: Option<Choice>,
}
#[cfg(windows)]
pub(super) fn default_windows_installs() -> Vec<(PathBuf, &'static str)> {
    let mut locations = Vec::new();
    let mut scan_foundation = |base: PathBuf, source: &'static str| {
        let foundation = base.join("Blender Foundation");
        let Ok(entries) = std::fs::read_dir(&foundation) else {
            return;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let text = name.to_str()?;
                if text.starts_with("Blender") {
                    Some(entry.path())
                } else {
                    None
                }
            })
            .collect();
        dirs.sort();
        dirs.reverse();
        for dir in dirs {
            locations.push((dir.join("blender.exe"), source));
        }
    };
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let base = PathBuf::from(pf);
        if base.is_absolute() {
            scan_foundation(base, "system");
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local).join("Programs");
        if base.is_absolute() {
            scan_foundation(base, "user");
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.is_absolute() {
                let candidate = dir.join("blender.exe");
                if candidate.is_file() {
                    locations.push((candidate, "path"));
                }
            }
        }
    }
    locations
}

pub struct Programs {
    directory: PathBuf,
}
/// File metadata evidence, not a signed identity or a guarantee against an OS-owner race.
pub fn identity(path: &Path) -> StudioResult<String> {
    let meta = std::fs::symlink_metadata(path).map_err(io)?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(error(
            "Blender executable changed or is not a regular file.",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(hash(
            format!(
                "{}:{}:{}:{}:{}:{}:{}",
                meta.dev(),
                meta.ino(),
                meta.len(),
                meta.mtime(),
                meta.mtime_nsec(),
                meta.ctime(),
                meta.ctime_nsec()
            )
            .as_bytes(),
        ))
    }
    #[cfg(windows)]
    {
        let id = cadre_daemon_support::win_fs::physical_identity(path)
            .map_err(|_| error("Blender executable changed or is not a regular file."))?;
        if id.is_dir {
            return Err(error(
                "Blender executable changed or is not a regular file.",
            ));
        }
        Ok(hash(
            format!(
                "{}:{}:{}:{:?}",
                id.volume,
                id.file_id,
                id.size,
                meta.modified().map_err(io)?
            )
            .as_bytes(),
        ))
    }
    #[cfg(not(any(unix, windows)))]
    {
        Ok(hash(
            format!("{}:{:?}", meta.len(), meta.modified().map_err(io)?).as_bytes(),
        ))
    }
}
impl Programs {
    pub fn new(state: PathBuf) -> Self {
        Self {
            directory: state.join("blender-program"),
        }
    }
    fn read(&self) -> StudioResult<Option<(Record, String)>> {
        match std::fs::symlink_metadata(&self.directory) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io(e)),
            Ok(_) => {}
        }
        let directory = receipts::private_directory(&self.directory)?;
        let path = directory.join("choice.json");
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io(e)),
            Ok(_) => {}
        }
        let bytes = receipts::read(&path, MAX_CHOICE)?;
        let record: Record = serde_json::from_slice(&bytes).map_err(io)?;
        let invalid = record.choice.as_ref().is_some_and(|c| {
            c.executable.len() >= 4096
                || !Path::new(&c.executable).is_absolute()
                || !super::is_blender_executable_name(Path::new(&c.executable))
                || super::version(c.version.as_bytes()).is_err()
                || c.identity.len() != 64
                || !c.identity.bytes().all(|c| c.is_ascii_hexdigit())
        });
        if record.schema != 1 || uuid::Uuid::parse_str(&record.nonce).is_err() || invalid {
            return Err(error(
                "The remembered Blender choice is invalid. Inspect its private metadata.",
            ));
        }
        Ok(Some((record, hash(&bytes))))
    }
    pub fn check(&self, params: &Value) -> StudioResult<()> {
        let expected = params
            .get("expectedChoice")
            .ok_or_else(|| error("Find Blender again before changing its remembered choice."))?;
        let actual = self.read()?.map(|(_, revision)| revision);
        if expected != &json!(actual) {
            return Err(error(
                "The remembered Blender choice changed. Find Blender again before confirming.",
            ));
        }
        Ok(())
    }
    fn write(&self, choice: Option<Choice>) -> StudioResult<()> {
        let record = Record {
            schema: 1,
            nonce: uuid::Uuid::new_v4().to_string(),
            choice,
        };
        let bytes = serde_json::to_vec(&record).map_err(io)?;
        if bytes.len() > MAX_CHOICE {
            return Err(error("Blender choice metadata is too large."));
        }
        let directory = receipts::private_directory(&self.directory)?;
        receipts::write(&directory, &directory.join("choice.json"), &bytes)
    }
    pub fn discover(&self) -> StudioResult<Value> {
        #[cfg(not(windows))]
        let mut locations = {
            let mut list = vec![(
                PathBuf::from("/Applications/Blender.app/Contents/MacOS/Blender"),
                "system",
            )];
            if let Some(home) = std::env::var_os("HOME") {
                let home = PathBuf::from(home);
                if home.is_absolute() {
                    list.push((
                        home.join("Applications/Blender.app/Contents/MacOS/Blender"),
                        "user",
                    ));
                }
            }
            list
        };
        #[cfg(windows)]
        let mut locations = default_windows_installs();
        let warning = match super::installer::candidate(self.directory.parent().unwrap()) {
            Ok(Some(candidate)) => {
                locations.push((candidate, "private official"));
                None
            }
            Ok(None) => None,
            Err(_) => Some("Private official Blender metadata needs inspection. Other Blender paths can still be checked and remembered."),
        };
        let mut discovery = self.discover_at(&locations)?;
        discovery["privateInstallWarning"] = json!(warning);
        Ok(discovery)
    }
    fn discover_at(&self, locations: &[(PathBuf, &str)]) -> StudioResult<Value> {
        let saved = self.read()?;
        let mut seen = HashSet::new();
        let mut candidates = Vec::new();
        let selected=saved.as_ref().and_then(|(record,_)|record.choice.as_ref()).map(|choice|{
            let path=Path::new(&choice.executable);seen.insert(path.to_path_buf());let observed=identity(path).ok();
            json!({"executable":choice.executable,"version":choice.version,"available":observed.is_some(),"changed":observed.as_ref().is_some_and(|id|id!=&choice.identity),"source":"remembered"})
        });
        for (path, source) in locations {
            #[cfg(windows)]
            if cadre_daemon_support::win_fs::physical_identity(path).is_err() {
                continue;
            }
            if let Ok(canonical) = path.canonicalize() {
                let display = PathBuf::from(cadre_fs::paths::strip_verbatim(
                    &canonical.to_string_lossy(),
                ));
                if canonical.is_file()
                    && super::is_blender_executable_name(&canonical)
                    && seen.insert(display.clone())
                {
                    candidates.push(json!({"executable":display,"source":source}));
                }
            }
        }
        Ok(
            json!({"selected":selected,"revision":saved.as_ref().map(|(_,revision)|revision),"candidates":candidates,"notice":"Discovery does not execute programs. Check and remember a path explicitly; every job checks it again."}),
        )
    }
    /// Router must compare executable identity before/after its probe and recheck owner admission.
    pub fn select(&self, params: &Value, executable: &Path, version: &str) -> StudioResult<Value> {
        self.check(params)?;
        let path = executable
            .to_str()
            .ok_or_else(|| error("Use a UTF-8 Blender path."))?;
        let display = cadre_fs::paths::strip_verbatim(path);
        if !executable.is_absolute()
            || display.len() >= 4096
            || !super::is_blender_executable_name(executable)
        {
            return Err(error("Choose an absolute Blender executable path."));
        }
        super::version(version.as_bytes())?;
        self.write(Some(Choice {
            executable: display,
            version: version.into(),
            identity: identity(executable)?,
        }))?;
        self.discover()
    }
    pub fn reset(&self, params: &Value) -> StudioResult<Value> {
        self.check(params)?;
        // Keep a unique reset tombstone: stale confirmations from an earlier absent state stay stale.
        self.write(None)?;
        self.discover()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    fn fixture() -> (tempfile::TempDir, Programs, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let engine = dir.path().join("Blender");
        std::fs::write(&engine, b"not executed").unwrap();
        let store = Programs::new(dir.path().join("state"));
        (dir, store, engine)
    }
    #[test]
    fn discovery_inspects_without_execution_or_allocating_private_state() {
        let (dir, store, engine) = fixture();
        let value = store
            .discover_at(&[(engine.clone(), "system"), (engine, "user")])
            .unwrap();
        assert_eq!(value["candidates"].as_array().unwrap().len(), 1);
        assert!(value["selected"].is_null());
        assert!(!dir.path().join("state").exists());
    }
    #[test]
    fn damaged_installer_metadata_preserves_manual_choice_discovery_select_and_reset() {
        let (dir, store, engine) = fixture();
        let private =
            receipts::private_directory(&dir.path().join("state/blender-toolchains")).unwrap();
        let damaged = private.join("current.json");
        std::fs::write(&damaged, b"invalid installer metadata").unwrap();
        let first = store.discover().unwrap();
        assert!(first["revision"].is_null());
        assert!(first["privateInstallWarning"]
            .as_str()
            .unwrap()
            .contains("inspection"));
        let selected = store
            .select(&json!({"expectedChoice":null}), &engine, "Blender 5.2.1")
            .unwrap();
        assert_eq!(selected["selected"]["executable"], json!(engine));
        let reset = store
            .reset(&json!({"expectedChoice":selected["revision"]}))
            .unwrap();
        assert!(reset["selected"].is_null());
        assert_eq!(
            std::fs::read(damaged).unwrap(),
            b"invalid installer metadata"
        );
    }
    #[test]
    fn restart_restores_exact_choice_and_cas_refuses_stale_reset_or_replacement() {
        let (dir, store, engine) = fixture();
        let first = store
            .select(&json!({"expectedChoice":null}), &engine, "Blender 4.5.3")
            .unwrap();
        assert_eq!(
            Programs::new(dir.path().join("state")).discover().unwrap()["selected"]["executable"],
            json!(engine)
        );
        assert!(store.reset(&json!({"expectedChoice":null})).is_err());
        assert!(store
            .select(&json!({"expectedChoice":null}), &engine, "Blender 4.5.4")
            .is_err());
        assert_eq!(store.discover().unwrap()["revision"], first["revision"]);
        store
            .reset(&json!({"expectedChoice":first["revision"]}))
            .unwrap();
        assert!(engine.is_file());
        assert!(store.discover().unwrap()["selected"].is_null());
    }
    #[test]
    fn choice_recreation_and_reset_tombstones_invalidate_old_confirmations() {
        let (_dir, store, engine) = fixture();
        let first = store
            .select(&json!({"expectedChoice":null}), &engine, "Blender 4.5.3")
            .unwrap();
        let reset = store
            .reset(&json!({"expectedChoice":first["revision"]}))
            .unwrap();
        assert!(reset["selected"].is_null());
        assert_ne!(reset["revision"], Value::Null);
        assert!(store
            .select(&json!({"expectedChoice":null}), &engine, "Blender 4.5.3")
            .is_err());
        let second = store
            .select(
                &json!({"expectedChoice":reset["revision"]}),
                &engine,
                "Blender 4.5.3",
            )
            .unwrap();
        assert_ne!(first["revision"], second["revision"]);
        assert!(store
            .reset(&json!({"expectedChoice":first["revision"]}))
            .is_err());
    }
    #[test]
    fn replaced_remembered_executable_is_reported_changed_without_execution() {
        let (_dir, store, engine) = fixture();
        store
            .select(&json!({"expectedChoice":null}), &engine, "Blender 4.5.3")
            .unwrap();
        assert_eq!(
            store.discover_at(&[]).unwrap()["selected"]["changed"],
            false
        );
        std::fs::write(&engine, b"different program bytes").unwrap();
        let found = store.discover_at(&[]).unwrap();
        assert_eq!(found["selected"]["changed"], true);
        assert_eq!(found["selected"]["available"], true);
    }
    #[test]
    fn missing_remembered_program_is_reported_and_never_substituted() {
        let (_dir, store, engine) = fixture();
        store
            .select(&json!({"expectedChoice":null}), &engine, "Blender 4.5.3")
            .unwrap();
        std::fs::remove_file(&engine).unwrap();
        let v = store.discover_at(&[]).unwrap();
        assert_eq!(v["selected"]["available"], false);
        assert_eq!(v["selected"]["executable"], json!(engine));
    }
    #[test]
    fn failed_validation_preserves_prior_choice() {
        let (_dir, store, engine) = fixture();
        let first = store
            .select(&json!({"expectedChoice":null}), &engine, "Blender 4.5.3")
            .unwrap();
        assert!(store
            .select(
                &json!({"expectedChoice":first["revision"]}),
                &engine,
                "not Blender"
            )
            .is_err());
        assert_eq!(store.discover().unwrap()["revision"], first["revision"]);
    }
    #[test]
    fn read_does_not_allocate_but_confirmed_empty_reset_invalidates_old_absent_revision() {
        let (dir, store, engine) = fixture();
        store.discover().unwrap();
        assert!(!dir.path().join("state").exists());
        let reset = store.reset(&json!({"expectedChoice":null})).unwrap();
        assert!(reset["selected"].is_null());
        assert!(reset["revision"].is_string());
        assert!(store
            .select(&json!({"expectedChoice":null}), &engine, "Blender 4.5.3")
            .is_err());
    }
    #[test]
    fn custody_refuses_symlink_directory_linked_or_oversized_records() {
        let (dir, store, engine) = fixture();
        let first = store
            .select(&json!({"expectedChoice":null}), &engine, "Blender 4.5.3")
            .unwrap();
        let path = store.directory.join("choice.json");
        let saved = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        symlink(&engine, &path).unwrap();
        assert!(store.discover().is_err());
        assert!(store
            .reset(&json!({"expectedChoice":first["revision"]}))
            .is_err());
        assert!(engine.is_file());
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, &saved).unwrap();
        std::fs::hard_link(&path, dir.path().join("linked")).unwrap();
        assert!(store.discover().is_err());
        std::fs::remove_file(dir.path().join("linked")).unwrap();
        std::fs::write(&path, vec![b'x'; MAX_CHOICE + 1]).unwrap();
        assert!(store.discover().is_err());
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&store.directory).unwrap();
        symlink(dir.path(), &store.directory).unwrap();
        assert!(store.discover().is_err());
    }
    #[test]
    fn invalid_schema_and_nonprivate_directory_are_refused() {
        let (_dir, store, engine) = fixture();
        store
            .select(&json!({"expectedChoice":null}), &engine, "Blender 4.5.3")
            .unwrap();
        let path = store.directory.join("choice.json");
        std::fs::write(
            &path,
            br#"{"schema":2,"executable":"/tmp/Blender","version":"Blender 4.5.3"}"#,
        )
        .unwrap();
        assert!(store.discover().is_err());
        std::fs::set_permissions(&store.directory, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(store.discover().is_err());
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn windows_program_discover_select_reset_and_custody_checks() {
        let dir = tempfile::tempdir().unwrap();
        let engine = dir.path().join("blender.exe");
        std::fs::write(&engine, b"not executed").unwrap();
        let store = Programs::new(dir.path().join("state"));
        let discovered = store
            .discover_at(&[(engine.clone(), "system"), (engine.clone(), "user")])
            .unwrap();
        assert_eq!(discovered["candidates"].as_array().unwrap().len(), 1);
        assert!(discovered["selected"].is_null());

        let selected = store
            .select(
                &json!({"expectedChoice":null}),
                &engine,
                "Blender 5.2.1 LTS",
            )
            .unwrap();
        let expected_display = cadre_fs::paths::strip_verbatim(&engine.to_string_lossy());
        assert_eq!(selected["selected"]["executable"], json!(expected_display));
        assert_eq!(selected["selected"]["changed"], json!(false));

        // Replacing the binary at the same path marks it changed without executing it.
        std::fs::write(&engine, b"different binary bytes").unwrap();
        assert_eq!(
            store.discover_at(&[]).unwrap()["selected"]["changed"],
            json!(true)
        );

        // Hardlink on choice.json is refused.
        let choice_path = store.directory.join("choice.json");
        let linked = dir.path().join("choice-hardlink.json");
        std::fs::hard_link(&choice_path, &linked).unwrap();
        assert!(store.discover().is_err());
        std::fs::remove_file(&linked).unwrap();

        let reset = store
            .reset(&json!({"expectedChoice":selected["revision"]}))
            .unwrap();
        assert!(reset["selected"].is_null());
        assert!(store
            .select(
                &json!({"expectedChoice":null}),
                &engine,
                "Blender 5.2.1 LTS"
            )
            .is_err());
    }
}
