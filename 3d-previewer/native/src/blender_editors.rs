//! Retained owner-authored Blender documents. Saves record evidence, never publish game assets.
use super::{error, hash, io, receipts, StudioResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};
const BLEND_LIMIT: usize = 64 * 1024 * 1024;
const WATCH_SECONDS: u64 = 12 * 60 * 60;
const MAX_EDITORS: usize = 16;
const MAX_SAVE_EVENTS: usize = 256;
const MAX_SAVE_REVIEWS: usize = 8;
// Historical save cards are useful after the live document has moved on, but they must not turn
// the owner-only editor directory into an unbounded archive. A single editor may retain at most
// this many byte snapshots and this much snapshot data; old terminal observations are evicted
// before a new card is admitted.
const MAX_SNAPSHOTS: usize = 32;
const SNAPSHOT_BYTES_LIMIT: usize = 256 * 1024 * 1024;
const HELPER: &str = include_str!("../../blender-edit.py");
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn string<'a>(p: &'a Value, key: &str, max: usize) -> StudioResult<&'a str> {
    p[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= max)
        .ok_or_else(|| error(format!("Missing or invalid {key}.")))
}
fn uuid(id: &str) -> StudioResult<()> {
    if uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id) {
        Ok(())
    } else {
        Err(error("Invalid Blender editor identity."))
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Record {
    schema: u8,
    id: String,
    root: String,
    game_id: String,
    thing: String,
    source_path: String,
    source_version: String,
    created_at: u64,
    touched_at: u64,
    saved_at: Option<u64>,
    saved_version: String,
    revision: u64,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    saves: Vec<SaveEvent>,
    #[serde(default)]
    older_saves: u64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SaveEvent {
    id: String,
    revision: u64,
    version: String,
    at: u64,
    status: SaveStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    result_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reviewed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    closed_result_status: Option<String>,
    /// Exact bytes captured when this card was observed. Both fields are optional so cards from
    /// before historical custody was introduced remain readable and dismissible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot_size: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot_sha256: Option<String>,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum SaveStatus {
    Waiting,
    Superseded,
    Dismissed,
    Reviewing,
    Reviewed,
    Completed,
}
struct SaveFeed {
    key: Value,
    rows: Vec<Value>,
    older: u64,
    generation: String,
}
struct Inner {
    directory: PathBuf,
    enabled: AtomicBool,
    serial: Mutex<()>,
    feed: Mutex<Option<SaveFeed>>,
    settling: Mutex<std::collections::HashMap<String, String>>,
}
#[derive(Clone)]
pub struct Editors(Arc<Inner>);
impl Editors {
    pub fn new(state: PathBuf) -> Self {
        let this = Self(Arc::new(Inner {
            directory: state.join("blender-editors"),
            enabled: AtomicBool::new(false),
            serial: Mutex::new(()),
            feed: Mutex::new(None),
            settling: Mutex::new(Default::default()),
        }));
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let weak = Arc::downgrade(&this.0);
            runtime.spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    let Some(inner) = weak.upgrade() else {
                        break;
                    };
                    let _ = tokio::task::spawn_blocking(move || Self(inner).poll()).await;
                }
            });
        }
        this
    }
    pub fn set_enabled(&self, enabled: bool) {
        let _guard = self.0.serial.lock().unwrap();
        self.0.enabled.store(enabled, Ordering::SeqCst);
        if !enabled {
            self.0.settling.lock().unwrap().clear();
        }
    }
    fn base(&self) -> StudioResult<PathBuf> {
        receipts::private_directory(&self.0.directory)
    }
    fn folder(&self, id: &str) -> StudioResult<PathBuf> {
        uuid(id)?;
        let path = self.base()?.join(id);
        let metadata = std::fs::symlink_metadata(&path).map_err(io)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(error(
                "The retained Blender editor directory was substituted.",
            ));
        }
        receipts::private_directory(&path)
    }
    /// The historical byte store is a fixed child of an owner-only editor folder. It is created
    /// lazily so legacy editor records continue to work without a migration.
    fn snapshots_folder(&self, id: &str) -> StudioResult<PathBuf> {
        let folder = self.folder(id)?;
        let path = folder.join("snapshots");
        if !path.try_exists().map_err(io)? {
            let builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = builder;
                builder.mode(0o700);
                builder
            };
            builder.create(&path).map_err(io)?;
        }
        receipts::private_directory(&path)
    }
    fn snapshot_path(&self, id: &str, save_id: &str) -> StudioResult<PathBuf> {
        uuid(save_id)?;
        Ok(self.snapshots_folder(id)?.join(format!("{save_id}.blend")))
    }
    fn existing_snapshot_path(&self, id: &str, save_id: &str) -> StudioResult<Option<PathBuf>> {
        uuid(save_id)?;
        let folder = self.folder(id)?.join("snapshots");
        let meta = match std::fs::symlink_metadata(&folder) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io(e)),
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(error(
                "The historical Blender snapshot directory was substituted.",
            ));
        }
        Ok(Some(folder.join(format!("{save_id}.blend"))))
    }
    fn ids(&self) -> StudioResult<Vec<String>> {
        let mut ids = Vec::new();
        for (i, entry) in std::fs::read_dir(self.base()?).map_err(io)?.enumerate() {
            if i >= MAX_EDITORS {
                return Err(error(
                    "Sixteen retained Blender editors are full; close Blender and explicitly forget an old editor.",
                ));
            }
            let entry = entry.map_err(io)?;
            let id = entry
                .file_name()
                .into_string()
                .map_err(|_| error("Invalid Blender editor storage entry."))?;
            uuid(&id)?;
            if !entry.file_type().map_err(io)?.is_dir() {
                return Err(error(
                    "Blender editor storage contains a substituted directory.",
                ));
            }
            ids.push(id);
        }
        Ok(ids)
    }
    fn record(&self, id: &str) -> StudioResult<Record> {
        let r: Record = serde_json::from_slice(&receipts::read(
            &self.folder(id)?.join("record.json"),
            256 * 1024,
        )?)
        .map_err(io)?;
        if r.schema != 1
            || r.id != id
            || r.root.len() > 256
            || r.game_id.is_empty()
            || r.game_id.len() > 160
            || r.thing.is_empty()
            || r.thing.len() > 80
            || r.source_path.len() > 4096
            || r.source_version.len() != 64
            || r.saved_version.len() != 64
            || r.created_at > now().saturating_add(60)
            || r.touched_at > now().saturating_add(60)
            || r.session_id
                .as_ref()
                .is_some_and(|s| s.is_empty() || s.len() > 256)
            || r.saves
                .windows(2)
                .any(|pair| pair[0].revision >= pair[1].revision)
            || r.saves
                .iter()
                .map(|event| &event.id)
                .collect::<std::collections::HashSet<_>>()
                .len()
                != r.saves.len()
            || r.saves
                .iter()
                .filter(|s| matches!(s.status, SaveStatus::Reviewing | SaveStatus::Reviewed))
                .count()
                > MAX_SAVE_REVIEWS
            || r.saves.len() > MAX_SAVE_EVENTS
            || r.saves.iter().any(|event| {
                uuid(&event.id).is_err()
                    || event.revision == 0
                    || event.revision > r.revision
                    || event.version.len() != 64
                    || !event.version.bytes().all(|b| b.is_ascii_hexdigit())
                    || event.at > now().saturating_add(60)
                    || event.result_id.as_ref().is_some_and(|id| uuid(id).is_err())
                    || matches!(
                        event.status,
                        SaveStatus::Reviewing | SaveStatus::Reviewed | SaveStatus::Completed
                    ) != event.result_id.is_some()
                    || event.result_id.is_some() != event.reviewed_version.is_some()
                    || event.reviewed_version.as_ref().is_some_and(|version| {
                        version.len() != 64 || !version.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                    || event
                        .closed_result_status
                        .as_ref()
                        .is_some_and(|status| status.len() > 64 || status.is_empty())
                    || (event.status == SaveStatus::Completed)
                        != event.closed_result_status.is_some()
                    || event.snapshot_size.is_some() != event.snapshot_sha256.is_some()
                    || event
                        .snapshot_size
                        .is_some_and(|size| size == 0 || size > BLEND_LIMIT)
                    || event.snapshot_sha256.as_ref().is_some_and(|sha| {
                        sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit())
                    })
            })
        {
            return Err(error(
                "Damaged Blender editor receipt; no document was opened or exported.",
            ));
        }
        Ok(r)
    }
    fn save(&self, r: &Record) -> StudioResult<()> {
        self.0.feed.lock().unwrap().take();
        let dir = self.folder(&r.id)?;
        receipts::write(
            &dir,
            &dir.join("record.json"),
            &serde_json::to_vec(r).map_err(io)?,
        )
    }
    fn document(&self, id: &str) -> StudioResult<Vec<u8>> {
        let bytes = receipts::read(&self.folder(id)?.join("project.blend"), BLEND_LIMIT)?;
        if !bytes.starts_with(b"BLENDER") {
            return Err(error(
                "The retained document is not an uncompressed Blender file.",
            ));
        }
        Ok(bytes)
    }
    fn snapshot_bytes(&self, r: &Record, event: &SaveEvent) -> StudioResult<Vec<u8>> {
        let size = event
            .snapshot_size
            .ok_or_else(|| error("This legacy save card has no retained Blender snapshot."))?;
        let sha = event
            .snapshot_sha256
            .as_deref()
            .ok_or_else(|| error("This legacy save card has no retained Blender snapshot."))?;
        let path = self
            .existing_snapshot_path(&r.id, &event.id)?
            .ok_or_else(|| error("The retained Blender save snapshot is missing."))?;
        let bytes = receipts::read(&path, BLEND_LIMIT)?;
        if bytes.len() != size || hash(&bytes) != sha || !bytes.starts_with(b"BLENDER") {
            return Err(error(
                "The retained Blender save snapshot was modified; export refused.",
            ));
        }
        Ok(bytes)
    }
    fn snapshot_available(&self, r: &Record, event: &SaveEvent) -> bool {
        self.snapshot_bytes(r, event).is_ok()
    }
    fn remove_snapshot(&self, id: &str, save_id: &str) -> StudioResult<()> {
        let Some(path) = self.existing_snapshot_path(id, save_id)? else {
            return Ok(());
        };
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io(e)),
        }
    }
    fn snapshot_usage(&self, id: &str) -> StudioResult<(usize, usize)> {
        let Some(path) = self.existing_snapshot_path(id, "00000000-0000-4000-8000-000000000000")?
        else {
            return Ok((0, 0));
        };
        let folder = path.parent().unwrap();
        let mut count = 0usize;
        let mut bytes = 0usize;
        for entry in std::fs::read_dir(folder).map_err(io)? {
            let entry = entry.map_err(io)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let id = name
                .strip_suffix(".blend")
                .ok_or_else(|| error("Unknown historical Blender snapshot file."))?;
            uuid(id)?;
            let meta = entry.metadata().map_err(io)?;
            if !meta.is_file() || entry.file_type().map_err(io)?.is_symlink() {
                return Err(error(
                    "Historical Blender snapshots must be regular owner files.",
                ));
            }
            count = count.saturating_add(1);
            bytes = bytes.saturating_add(
                usize::try_from(meta.len())
                    .map_err(|_| error("Historical Blender snapshot is too large."))?,
            );
        }
        Ok((count, bytes))
    }
    /// Remove only files named by retained save events. Unknown files or substituted entries are
    /// refused, so cleanup cannot follow a workspace-controlled path.
    fn prune_snapshots(&self, r: &Record) -> StudioResult<()> {
        let folder = self.folder(&r.id)?.join("snapshots");
        let metadata = match std::fs::symlink_metadata(&folder) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(io(e)),
        };
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(error(
                "The historical Blender snapshot directory was substituted.",
            ));
        }
        let retained: std::collections::HashSet<_> =
            r.saves.iter().map(|s| s.id.as_str()).collect();
        let mut entries = Vec::new();
        for (index, entry) in std::fs::read_dir(&folder).map_err(io)?.enumerate() {
            if index >= MAX_SNAPSHOTS + MAX_SAVE_EVENTS {
                return Err(error(
                    "Historical Blender snapshot storage exceeds its entry limit.",
                ));
            }
            let entry = entry.map_err(io)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let id = name
                .strip_suffix(".blend")
                .ok_or_else(|| error("Unknown historical Blender snapshot file."))?;
            uuid(id)?;
            let meta = entry.metadata().map_err(io)?;
            if !meta.is_file() || entry.file_type().map_err(io)?.is_symlink() {
                return Err(error(
                    "Historical Blender snapshots must be regular owner files.",
                ));
            }
            let _ = usize::try_from(meta.len())
                .map_err(|_| error("Historical Blender snapshot is too large."))?;
            entries.push((id.to_owned(), entry.path()));
        }
        // An event can be evicted only after its card has become terminal. This keeps a historical
        // card useful through an explicit review while still cleaning orphaned files after a crash.
        for (id, path) in entries {
            if !retained.contains(id.as_str()) {
                std::fs::remove_file(path).map_err(io)?;
            }
        }
        // Capacity is enforced by poll after orphan cleanup, where terminal events can be
        // evicted while their files remain until the replacement record is durable.
        Ok(())
    }
    fn view(r: &Record) -> Value {
        json!({"id":r.id,"gameId":r.game_id,"thing":r.thing,"sourcePath":r.source_path,"sourceVersion":r.source_version,"createdAt":r.created_at,"touchedAt":r.touched_at,"watchUntil":r.touched_at.saturating_add(WATCH_SECONDS),"savedAt":r.saved_at,"savedVersion":r.saved_version,"revision":r.revision,"chatId":r.session_id,"saveEvents":r.saves.len(),"olderSaveEvents":r.older_saves})
    }
    fn available(&self, id: &str) -> bool {
        self.folder(id)
            .ok()
            .and_then(|folder| std::fs::symlink_metadata(folder.join("project.blend")).ok())
            .is_some_and(|meta| {
                meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= BLEND_LIMIT as u64
            })
    }
    pub fn history(&self, root: &str, game: &str) -> StudioResult<Value> {
        let _guard = self.0.serial.lock().unwrap();
        let mut editors = Vec::new();
        for id in self.ids()? {
            let Ok(r) = self.record(&id) else {
                continue;
            };
            if r.root == root && (game.is_empty() || r.game_id == game) {
                let mut v = Self::view(&r);
                v["available"] = json!(self.available(&id));
                editors.push(v);
            }
        }
        Ok(json!({"editors":editors}))
    }
    pub fn existing(&self, root: &str, p: &Value) -> StudioResult<Option<Value>> {
        let _guard = self.0.serial.lock().unwrap();
        let game = string(p, "expectedGameId", 160)?;
        let thing = string(p, "thing", 80)?;
        for id in self.ids()? {
            let Ok(mut r) = self.record(&id) else {
                continue;
            };
            if r.root == root && r.game_id == game && r.thing == thing {
                self.document(&id)?;
                r.touched_at = now();
                self.save(&r)?;
                return Ok(Some(Self::view(&r)));
            }
        }
        Ok(None)
    }
    pub fn reopen(&self, root: &str, p: &Value) -> StudioResult<Value> {
        let _guard = self.0.serial.lock().unwrap();
        let id = string(p, "id", 36)?;
        let mut r = self.record(id)?;
        if r.root != root || p["expectedGameId"].as_str() != Some(r.game_id.as_str()) {
            return Err(error(
                "This retained editor belongs to another workspace/game.",
            ));
        }
        self.document(id)?;
        r.touched_at = now();
        self.save(&r)?;
        Ok(Self::view(&r))
    }
    #[cfg(test)]
    pub fn create(&self, root: &str, p: &Value, bytes: &[u8]) -> StudioResult<Value> {
        self.create_bound(root, p, bytes, None)
    }
    pub fn create_bound(
        &self,
        root: &str,
        p: &Value,
        bytes: &[u8],
        session: Option<&str>,
    ) -> StudioResult<Value> {
        let _guard = self.0.serial.lock().unwrap();
        if session.is_some_and(|s| s.is_empty() || s.len() > 256) {
            return Err(error("Invalid original Blender chat identity."));
        }
        if self.ids()?.len() >= MAX_EDITORS {
            return Err(error(
                "Sixteen retained Blender editors are full. Explicitly forget an old editor first.",
            ));
        }
        if bytes.len() > BLEND_LIMIT || !bytes.starts_with(b"BLENDER") {
            return Err(error("Blender returned an invalid or oversized document."));
        }
        let source_version = string(p, "expectedVersion", 64)?.to_owned();
        if source_version.len() != 64 || !source_version.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(error("Invalid original model version."));
        }
        let r = Record {
            schema: 1,
            id: uuid::Uuid::new_v4().to_string(),
            root: root.into(),
            game_id: string(p, "expectedGameId", 160)?.into(),
            thing: string(p, "thing", 80)?.into(),
            source_path: string(p, "path", 4096)?.into(),
            source_version,
            created_at: now(),
            touched_at: now(),
            saved_at: None,
            saved_version: hash(bytes),
            revision: 0,
            session_id: session.map(str::to_owned),
            saves: Vec::new(),
            older_saves: 0,
        };
        let folder = receipts::private_directory(&self.base()?.join(&r.id))?;
        receipts::write(&folder, &folder.join("project.blend"), bytes)?;
        self.save(&r)?;
        Ok(Self::view(&r))
    }
    pub fn path(&self, id: &str) -> StudioResult<PathBuf> {
        self.document(id)?;
        Ok(self.folder(id)?.join("project.blend"))
    }
    #[cfg(test)]
    pub fn export_snapshot(&self, root: &str, p: &Value) -> StudioResult<(Vec<u8>, Value)> {
        self.export_snapshot_bound(root, p, None)
    }
    pub fn export_snapshot_bound(
        &self,
        root: &str,
        p: &Value,
        session: Option<&str>,
    ) -> StudioResult<(Vec<u8>, Value)> {
        let _guard = self.0.serial.lock().unwrap();
        let r = self.record(string(p, "id", 36)?)?;
        if r.session_id.is_some() && r.session_id.as_deref() != session {
            return Err(error(
                "This retained document belongs to its original chat. Open that exact chat before exporting.",
            ));
        }
        if r.root != root
            || string(p, "expectedGameId", 160)? != r.game_id
            || string(p, "thing", 80)? != r.thing
            || p["path"].as_str() != Some(r.source_path.as_str())
            || p["expectedVersion"].as_str() != Some(r.source_version.as_str())
            || (p.get("saveId").is_none()
                && p["expectedSavedVersion"].as_str() != Some(r.saved_version.as_str()))
        {
            return Err(error(
                "The original Blender editor, saved revision or model selection changed. Refresh before exporting.",
            ));
        }
        let (bytes, editor) = if let Some(save_id) = p["saveId"].as_str() {
            let event = r
                .saves
                .iter()
                .find(|event| event.id == save_id)
                .ok_or_else(|| {
                    error("This save event is no longer retained. Refresh the cards.")
                })?;
            if p["expectedSavedVersion"].as_str() != Some(event.version.as_str()) {
                return Err(error(
                    "The selected historical save changed. Refresh its card.",
                ));
            }
            // New cards export their exact retained bytes. Only a legacy event with no snapshot
            // metadata may use today's live document, and only while its digest still matches;
            // damaged or missing retained bytes must never silently fall back to newer content.
            let bytes = if event.snapshot_size.is_none() {
                if event.version != r.saved_version {
                    return Err(error(
                        "This legacy save card has no retained snapshot for its older document.",
                    ));
                }
                self.document(&r.id)?
            } else {
                self.snapshot_bytes(&r, event)?
            };
            if hash(&bytes) != event.version {
                return Err(error(
                    "The retained Blender save snapshot changed; export refused.",
                ));
            }
            let mut editor = Self::view(&r);
            editor["savedVersion"] = json!(event.version);
            editor["revision"] = json!(event.revision);
            (bytes, editor)
        } else {
            let bytes = self.document(&r.id)?;
            if hash(&bytes) != r.saved_version {
                return Err(error(
                    "Blender is saving or has a newer revision. Wait for the saved card and review it.",
                ));
            }
            (bytes, Self::view(&r))
        };
        Ok((bytes, editor))
    }
    /// A full bounded snapshot, paged by a fingerprint so mutations cannot mix pages.
    /// The caller supplies the authenticated chat; params never choose another session.
    pub fn saves(&self, root: &str, session: Option<&str>, p: &Value) -> StudioResult<Value> {
        let _guard = self.0.serial.lock().unwrap();
        let offset = p
            .get("offset")
            .map_or(Some(0), Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| error("Invalid save evidence offset."))?;
        let key = json!([
            root,
            session,
            p["expectedGameId"],
            p["includeUnbound"] == true
        ]);
        let mut cached = self.0.feed.lock().unwrap();
        if offset == 0 || cached.as_ref().is_none_or(|feed| feed.key != key) {
            let mut rows = Vec::new();
            let mut older = 0u64;
            for id in self.ids()? {
                let Ok(r) = self.record(&id) else { continue };
                let unbound = r.session_id.is_none();
                if r.root != root
                    || (r.session_id.as_deref() != session
                        && !(unbound && p["includeUnbound"] == true))
                    || p["expectedGameId"]
                        .as_str()
                        .is_some_and(|game| game != r.game_id)
                {
                    continue;
                }
                older = older.saturating_add(r.older_saves);
                let available = self.available(&id);
                for save in &r.saves {
                    rows.push(json!({"editor":Self::view(&r),"save":save,"available":available,"snapshotAvailable":self.snapshot_available(&r, save)}));
                }
            }
            rows.sort_by(|a, b| {
                (
                    a["save"]["at"].as_u64(),
                    a["editor"]["id"].as_str(),
                    a["save"]["revision"].as_u64(),
                    a["save"]["id"].as_str(),
                )
                    .cmp(&(
                        b["save"]["at"].as_u64(),
                        b["editor"]["id"].as_str(),
                        b["save"]["revision"].as_u64(),
                        b["save"]["id"].as_str(),
                    ))
            });
            let generation = hash(&serde_json::to_vec(&(older, &rows)).map_err(io)?);
            *cached = Some(SaveFeed {
                key,
                rows,
                older,
                generation,
            });
        }
        let feed = cached.as_ref().unwrap();
        let (rows, older, generation) = (&feed.rows, feed.older, &feed.generation);
        if p["generation"]
            .as_str()
            .is_some_and(|expected| expected != generation.as_str())
        {
            return Err(error(
                "Blender save evidence changed while paging. Refresh all cards.",
            ));
        }
        if offset > rows.len() {
            return Err(error("Invalid save evidence offset."));
        }
        let end = (offset + 8).min(rows.len());
        Ok(
            json!({"generation":generation,"offset":offset,"rows":&rows[offset..end],"next":if end < rows.len(){Some(end)}else{None},"total":rows.len(),"older":older}),
        )
    }
    pub fn bind_chat(&self, root: &str, session: Option<&str>, p: &Value) -> StudioResult<Value> {
        let _guard = self.0.serial.lock().unwrap();
        let session = session
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .ok_or_else(|| {
                error("Open this game from the exact chat before binding its save cards.")
            })?;
        let mut r = self.record(string(p, "id", 36)?)?;
        if r.root != root || p["expectedGameId"].as_str() != Some(r.game_id.as_str()) {
            return Err(error("This editor belongs to another game/workspace."));
        }
        if let Some(original) = &r.session_id {
            if original != session {
                return Err(error(
                    "These save cards already belong to their original chat.",
                ));
            }
        } else {
            if r.saves
                .iter()
                .any(|event| matches!(event.status, SaveStatus::Reviewing | SaveStatus::Reviewed))
            {
                return Err(error(
                    "Inspect and close project-only save reviews before binding their cards to a chat. Their immutable exports retain their original scope.",
                ));
            }
            r.session_id = Some(session.to_owned());
            self.save(&r)?;
        }
        Ok(Self::view(&r))
    }
    fn event<'a>(r: &'a mut Record, p: &Value) -> StudioResult<&'a mut SaveEvent> {
        let id = string(p, "saveId", 36)?;
        r.saves
            .iter_mut()
            .find(|save| save.id == id)
            .ok_or_else(|| error("This save event is no longer retained. Refresh the cards."))
    }
    fn custody(r: &Record, root: &str, session: Option<&str>, p: &Value) -> StudioResult<()> {
        if r.root != root
            || r.session_id.as_deref() != session
            || p["expectedGameId"].as_str() != Some(r.game_id.as_str())
        {
            return Err(error(
                "The original Blender game, workspace or chat changed.",
            ));
        }
        Ok(())
    }
    pub fn dismiss_save(
        &self,
        root: &str,
        session: Option<&str>,
        p: &Value,
    ) -> StudioResult<Value> {
        let _guard = self.0.serial.lock().unwrap();
        let mut r = self.record(string(p, "id", 36)?)?;
        Self::custody(&r, root, session, p)?;
        let event = Self::event(&mut r, p)?;
        if event.status != SaveStatus::Waiting {
            return Err(error(
                "This save is no longer waiting. Refresh before dismissing it.",
            ));
        }
        event.status = SaveStatus::Dismissed;
        self.save(&r)?;
        Ok(json!({"dismissed":true}))
    }
    /// Persist the save/export correlation before any conversion can run.
    pub fn begin_save_review(
        &self,
        root: &str,
        session: Option<&str>,
        p: &Value,
        result: &str,
    ) -> StudioResult<Value> {
        let _guard = self.0.serial.lock().unwrap();
        uuid(result)?;
        let mut r = self.record(string(p, "id", 36)?)?;
        Self::custody(&r, root, session, p)?;
        if r.saves
            .iter()
            .filter(|s| matches!(s.status, SaveStatus::Reviewing | SaveStatus::Reviewed))
            .count()
            >= MAX_SAVE_REVIEWS
        {
            return Err(error(
                "Eight Blender save reviews are retained. Inspect their export/import recovery before starting another.",
            ));
        }
        let event = Self::event(&mut r, p)?;
        let current = event.version.clone();
        if p["expectedSavedVersion"].as_str() != Some(current.as_str()) {
            return Err(error(
                "The selected retained save changed. Review its exact saved digest.",
            ));
        }
        if event.status != SaveStatus::Waiting {
            return Err(error(
                "This save is no longer waiting. Refresh before reviewing it.",
            ));
        }
        event.status = SaveStatus::Reviewing;
        event.result_id = Some(result.to_owned());
        event.reviewed_version = Some(current);
        self.save(&r)?;
        Ok(Self::view(&r))
    }
    pub fn finish_save_review(
        &self,
        root: &str,
        session: Option<&str>,
        p: &Value,
        result: &str,
    ) -> StudioResult<()> {
        let _guard = self.0.serial.lock().unwrap();
        let mut r = self.record(string(p, "id", 36)?)?;
        Self::custody(&r, root, session, p)?;
        let event = Self::event(&mut r, p)?;
        if event.status != SaveStatus::Reviewing || event.result_id.as_deref() != Some(result) {
            return Err(error("The save/export correlation changed."));
        }
        event.status = SaveStatus::Reviewed;
        self.save(&r)
    }
    /// Explicitly release a review slot only after its authoritative result state was inspected.
    /// This closes evidence; it does not assert that game binding succeeded.
    pub fn close_save(
        &self,
        root: &str,
        session: Option<&str>,
        p: &Value,
        result_status: &str,
    ) -> StudioResult<Value> {
        let _guard = self.0.serial.lock().unwrap();
        if matches!(result_status, "running" | "importing") {
            return Err(error(
                "Wait for the active export/import before closing its save review.",
            ));
        }
        let mut r = self.record(string(p, "id", 36)?)?;
        Self::custody(&r, root, session, p)?;
        let event = Self::event(&mut r, p)?;
        if !matches!(event.status, SaveStatus::Reviewing | SaveStatus::Reviewed)
            || event.result_id.as_deref() != p["resultId"].as_str()
        {
            return Err(error(
                "Inspect the exact save/export receipt before closing this review.",
            ));
        }
        event.status = SaveStatus::Completed;
        event.closed_result_status = Some(result_status.to_owned());
        self.save(&r)?;
        Ok(json!({"closed":true,"resultStatus":result_status}))
    }
    pub fn storage(&self) -> StudioResult<Value> {
        let _guard = self.0.serial.lock().unwrap();
        let mut rows = Vec::new();
        for id in self.ids()? {
            let status = if self.record(&id).is_ok() {
                "retained-unverified"
            } else {
                "damaged-or-interrupted"
            };
            rows.push(json!({"id":id,"status":status}));
        }
        Ok(json!({"editors":rows,"limit":MAX_EDITORS}))
    }
    pub fn forget_stored(&self, p: &Value) -> StudioResult<Value> {
        let _guard = self.0.serial.lock().unwrap();
        self.remove(string(p, "id", 36)?)
    }
    fn remove(&self, id: &str) -> StudioResult<Value> {
        self.0.feed.lock().unwrap().take();
        let folder = self.folder(id)?;
        let mut recognized = Vec::new();
        for (index, entry) in std::fs::read_dir(&folder).map_err(io)?.enumerate() {
            if index >= 8 {
                return Err(error(
                    "Inspect unexpected private editor files before cleanup.",
                ));
            }
            let entry = entry.map_err(io)?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "snapshots" {
                let metadata = entry.metadata().map_err(io)?;
                if !metadata.is_dir() || entry.file_type().map_err(io)?.is_symlink() {
                    return Err(error(
                        "The historical Blender snapshot directory was substituted.",
                    ));
                }
                let mut snapshots = Vec::new();
                for (snapshot_index, snapshot) in
                    std::fs::read_dir(entry.path()).map_err(io)?.enumerate()
                {
                    if snapshot_index >= MAX_SNAPSHOTS + MAX_SAVE_EVENTS {
                        return Err(error(
                            "Inspect unexpected historical Blender snapshots before cleanup.",
                        ));
                    }
                    let snapshot = snapshot.map_err(io)?;
                    let snapshot_name = snapshot.file_name().to_string_lossy().into_owned();
                    let snapshot_id = snapshot_name
                        .strip_suffix(".blend")
                        .ok_or_else(|| error("Unknown historical Blender snapshot file."))?;
                    uuid(snapshot_id)?;
                    let snapshot_meta = snapshot.metadata().map_err(io)?;
                    if !snapshot_meta.is_file()
                        || snapshot.file_type().map_err(io)?.is_symlink()
                        || snapshot_meta.len() > BLEND_LIMIT as u64
                    {
                        return Err(error(
                            "Historical Blender snapshots must be bounded regular files.",
                        ));
                    }
                    snapshots.push(snapshot.path());
                }
                for snapshot in snapshots {
                    std::fs::remove_file(snapshot).map_err(io)?;
                }
                std::fs::remove_dir(entry.path()).map_err(io)?;
                continue;
            }
            let pending = name
                .strip_prefix(".pending-")
                .and_then(|s| s.strip_suffix(".tmp"))
                .is_some_and(|s| uuid(s).is_ok());
            if !["project.blend", "record.json"].contains(&name.as_ref()) && !pending {
                return Err(error(
                    "Close Blender and inspect unexpected editor files before cleanup.",
                ));
            }
            recognized.push(entry.path());
        }
        // Only fixed private filenames or recognizable atomic-write leftovers, never recursion.
        for path in recognized {
            std::fs::remove_file(path).map_err(io)?;
        }
        std::fs::remove_dir(folder).map_err(io)?;
        self.0.settling.lock().unwrap().remove(id);
        Ok(json!({"forgotten":true}))
    }
    pub fn forget(&self, root: &str, p: &Value) -> StudioResult<Value> {
        let _guard = self.0.serial.lock().unwrap();
        let id = string(p, "id", 36)?;
        let r = self.record(id)?;
        if r.root != root || p["expectedGameId"].as_str() != Some(r.game_id.as_str()) {
            return Err(error(
                "This retained editor belongs to another workspace/game.",
            ));
        }
        self.remove(id)
    }
    pub fn poll(&self) -> StudioResult<()> {
        let _guard = self.0.serial.lock().unwrap();
        if !self.0.enabled.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut settling = self.0.settling.lock().unwrap();
        for id in self.ids()? {
            let Ok(mut r) = self.record(&id) else {
                settling.remove(&id);
                continue;
            };
            if now() > r.touched_at.saturating_add(WATCH_SECONDS) {
                settling.remove(&id);
                continue;
            }
            let Ok(bytes) = self.document(&id) else {
                settling.remove(&id);
                continue;
            };
            let digest = hash(&bytes);
            if digest == r.saved_version {
                settling.remove(&id);
                continue;
            }
            if settling.get(&id) != Some(&digest) {
                settling.insert(id, digest);
                continue;
            }
            // Remove only orphaned snapshot files before changing the in-memory record. Files
            // belonging to an event we may evict below must survive until the replacement record
            // has been written, so a failed admission cannot damage the persisted card history.
            self.prune_snapshots(&r)?;
            r.saved_version = digest.clone();
            r.revision = r.revision.saturating_add(1);
            r.saved_at = Some(now());
            r.touched_at = now();
            for event in &mut r.saves {
                if event.status == SaveStatus::Waiting {
                    event.status = SaveStatus::Superseded;
                }
            }
            let mut evicted_snapshots = Vec::new();
            if r.saves.len() >= MAX_SAVE_EVENTS {
                let old = r
                    .saves
                    .iter()
                    .position(|s| {
                        matches!(
                            s.status,
                            SaveStatus::Superseded | SaveStatus::Dismissed | SaveStatus::Completed
                        )
                    })
                    .ok_or_else(|| {
                        error("Blender save evidence is full. Resolve retained reviews before observing more saves.")
                    })?;
                evicted_snapshots.push(r.saves[old].id.clone());
                r.saves.remove(old);
                r.older_saves = r.older_saves.saturating_add(1);
            }
            // Keep the evicted event's file until the replacement record is durable. Otherwise a
            // failed snapshot write could leave the persisted old card pointing at nothing.
            let (snapshot_count, snapshot_bytes) = self.snapshot_usage(&r.id)?;
            let mut evicted_count = evicted_snapshots
                .iter()
                .filter(|id| {
                    self.existing_snapshot_path(&r.id, id)
                        .ok()
                        .flatten()
                        .and_then(|path| std::fs::symlink_metadata(path).ok())
                        .is_some_and(|meta| meta.is_file() && !meta.file_type().is_symlink())
                })
                .count();
            let mut evicted_bytes = evicted_snapshots
                .iter()
                .filter_map(|id| {
                    self.existing_snapshot_path(&r.id, id)
                        .ok()
                        .flatten()
                        .and_then(|path| std::fs::symlink_metadata(path).ok())
                        .filter(|meta| meta.is_file() && !meta.file_type().is_symlink())
                        .and_then(|meta| usize::try_from(meta.len()).ok())
                })
                .sum::<usize>();
            while snapshot_count.saturating_sub(evicted_count) >= MAX_SNAPSHOTS
                || snapshot_bytes
                    .saturating_sub(evicted_bytes)
                    .saturating_add(bytes.len())
                    > SNAPSHOT_BYTES_LIMIT
            {
                let mut candidate = None;
                for (index, event) in r.saves.iter().enumerate() {
                    if !matches!(
                        event.status,
                        SaveStatus::Superseded | SaveStatus::Dismissed | SaveStatus::Completed
                    ) || evicted_snapshots.iter().any(|id| id == &event.id)
                    {
                        continue;
                    }
                    let Some(path) = self.existing_snapshot_path(&r.id, &event.id)? else {
                        continue;
                    };
                    let Ok(meta) = std::fs::symlink_metadata(path) else {
                        continue;
                    };
                    if meta.is_file() && !meta.file_type().is_symlink() {
                        let size = usize::try_from(meta.len())
                            .map_err(|_| error("Historical Blender snapshot is too large."))?;
                        candidate = Some((index, event.id.clone(), size));
                        break;
                    }
                }
                let Some((index, id, size)) = candidate else {
                    return Err(error(
                        "Historical Blender snapshots are full; close or forget old save cards before observing another save.",
                    ));
                };
                r.saves.remove(index);
                r.older_saves = r.older_saves.saturating_add(1);
                evicted_snapshots.push(id);
                evicted_count = evicted_count.saturating_add(1);
                evicted_bytes = evicted_bytes.saturating_add(size);
            }
            r.saves.push(SaveEvent {
                id: uuid::Uuid::new_v4().to_string(),
                revision: r.revision,
                version: r.saved_version.clone(),
                at: r.saved_at.unwrap(),
                status: SaveStatus::Waiting,
                result_id: None,
                reviewed_version: None,
                closed_result_status: None,
                snapshot_size: None,
                snapshot_sha256: None,
            });
            // Copy the exact bytes Blender settled on before publishing the card. A failed copy
            // leaves the card as legacy metadata and never causes a put-back or other action.
            let save = r.saves.last_mut().unwrap();
            let snapshot = self.snapshot_path(&r.id, &save.id)?;
            let snapshot_dir = snapshot.parent().unwrap();
            let _ = receipts::private_directory(snapshot_dir)?;
            receipts::write(snapshot_dir, &snapshot, &bytes)?;
            save.snapshot_size = Some(bytes.len());
            save.snapshot_sha256 = Some(digest);
            self.save(&r)?;
            for old_id in evicted_snapshots {
                self.remove_snapshot(&r.id, &old_id)?;
            }
            self.prune_snapshots(&r)?;
            settling.remove(&id);
        }
        Ok(())
    }
}
/// Fixed scripts run against private copies, never a live document or a frame-supplied script.
#[cfg(any(unix, windows))]
pub async fn convert(
    engine: &Path,
    scratch: &Path,
    input: &[u8],
    export: bool,
    check: &(dyn Fn() -> StudioResult<()> + Send + Sync),
) -> StudioResult<(Vec<u8>, Value)> {
    if HELPER.is_empty() {
        return Err(error(
            "This daemon was built without its Blender editing helper.",
        ));
    }
    std::fs::write(
        scratch.join(if export { "input.blend" } else { "input.glb" }),
        input,
    )
    .map_err(io)?;
    std::fs::write(scratch.join("blender-edit.py"), HELPER).map_err(io)?;
    super::process(
        engine,
        scratch,
        &[
            "-b",
            "--factory-startup",
            "--disable-autoexec",
            "-noaudio",
            "--python-exit-code",
            "1",
            "--python",
            "blender-edit.py",
            "--",
            if export { "export" } else { "create" },
        ],
        60,
        check,
    )
    .await?;
    let bytes = receipts::read(
        &scratch.join(if export { "output.glb" } else { "output.blend" }),
        if export { super::LIMIT } else { BLEND_LIMIT },
    )?;
    if export {
        super::validate(&bytes)?;
    }
    let report =
        serde_json::from_slice(&receipts::read(&scratch.join("report.json"), 4096)?).map_err(io)?;
    check()?;
    Ok((bytes, report))
}
#[cfg(target_os = "macos")]
pub async fn open(engine: &Path, document: &Path) -> StudioResult<()> {
    let app = engine
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or_else(|| {
            error("Choose Blender inside a Blender.app bundle to open its editing window.")
        })?;
    let status = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        cadre_process::tokio_command("/usr/bin/open")
            .args(["-n", "-a"])
            .arg(app)
            .arg("--args")
            .args(["--factory-startup", "--disable-autoexec", "--python-expr", "import bpy; bpy.context.preferences.filepaths.save_version=0; bpy.context.preferences.view.show_splash=False"])
            .arg(document)
            .kill_on_drop(true)
            .status(),
    )
    .await
    .map_err(|_| error("Opening Blender exceeded twenty seconds."))?
    .map_err(io)?;
    if !status.success() {
        return Err(error(
            "Blender did not open. The retained editing document was kept.",
        ));
    }
    Ok(())
}
#[cfg(windows)]
pub async fn open(engine: &Path, document: &Path) -> StudioResult<()> {
    let mut cmd = cadre_process::tokio_command(engine);
    cmd.args([
        "--factory-startup",
        "--disable-autoexec",
        "--python-expr",
        "import bpy; bpy.context.preferences.filepaths.save_version=0; bpy.context.preferences.view.show_splash=False",
    ])
    .arg(document)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    // Detach the interactive Blender GUI from the daemon console and process group
    // (CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS).
    .creation_flags(0x0000_0200 | 0x0000_0008);
    cmd.spawn()
        .map_err(|_| error("Blender did not open. The retained editing document was kept."))?;
    Ok(())
}
#[cfg(not(any(target_os = "macos", windows)))]
pub async fn open(_: &Path, _: &Path) -> StudioResult<()> {
    Err(error(
        "Blender editing currently requires a local macOS or Windows desktop.",
    ))
}

#[cfg(not(any(unix, windows)))]
pub async fn convert(
    _: &Path,
    _: &Path,
    _: &[u8],
    _: bool,
    _: &(dyn Fn() -> StudioResult<()> + Send + Sync),
) -> StudioResult<(Vec<u8>, Value)> {
    Err(error(
        "Blender editing currently requires a local macOS or Windows desktop.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input() -> Value {
        json!({"expectedGameId":"game","thing":"crate","path":"assets/crate.glb","expectedVersion":"a".repeat(64)})
    }
    fn bytes(n: u8) -> Vec<u8> {
        let mut b = b"BLENDER-v450".to_vec();
        b.push(n);
        b
    }
    fn created() -> (tempfile::TempDir, Editors, Value) {
        let state = tempfile::tempdir().unwrap();
        let editors = Editors::new(state.path().into());
        editors.set_enabled(true);
        let row = editors.create("root-one", &input(), &bytes(0)).unwrap();
        (state, editors, row)
    }
    fn export(row: &Value) -> Value {
        let mut p = input();
        p["id"] = row["id"].clone();
        p["expectedSavedVersion"] = row["savedVersion"].clone();
        p
    }
    fn settled(e: &Editors, row: &Value, n: u8) -> Value {
        std::fs::write(e.path(row["id"].as_str().unwrap()).unwrap(), bytes(n)).unwrap();
        e.poll().unwrap();
        e.poll().unwrap();
        e.saves("root-one", Some("chat-one"), &json!({})).unwrap()
    }
    #[test]
    fn save_card_snapshot_is_exact_after_the_live_document_moves_and_survives_restart() {
        let state = tempfile::tempdir().unwrap();
        let e = Editors::new(state.path().into());
        e.set_enabled(true);
        let row = e
            .create_bound("root-one", &input(), &bytes(0), Some("chat-one"))
            .unwrap();
        let feed = settled(&e, &row, 1);
        let save = feed["rows"][0]["save"].clone();
        assert_eq!(save["snapshotSize"], bytes(1).len());
        assert_eq!(save["snapshotSha256"], hash(&bytes(1)));
        assert_eq!(feed["rows"][0]["snapshotAvailable"], true);
        std::fs::write(e.path(row["id"].as_str().unwrap()).unwrap(), bytes(2)).unwrap();
        let mut params = export(&feed["rows"][0]["editor"]);
        params["saveId"] = save["id"].clone();
        params["expectedSavedVersion"] = save["version"].clone();
        let (historical, view) = e
            .export_snapshot_bound("root-one", &params, Some("chat-one"))
            .unwrap();
        assert_eq!(historical, bytes(1));
        assert_eq!(view["savedVersion"], save["version"]);
        drop(e);
        let restarted = Editors::new(state.path().into());
        let (historical, _) = restarted
            .export_snapshot_bound("root-one", &params, Some("chat-one"))
            .unwrap();
        assert_eq!(historical, bytes(1));
    }
    #[test]
    fn terminal_snapshots_are_evicted_before_the_thirty_second_snapshot_limit_stalls_saves() {
        let state = tempfile::tempdir().unwrap();
        let e = Editors::new(state.path().into());
        e.set_enabled(true);
        let row = e
            .create_bound("root-one", &input(), &bytes(0), Some("chat-one"))
            .unwrap();
        let first = settled(&e, &row, 1);
        let editor_id = row["id"].as_str().unwrap();
        let first_id = first["rows"][0]["save"]["id"].as_str().unwrap().to_owned();
        for n in 2..=33 {
            settled(&e, &row, n);
        }
        let record = e.record(editor_id).unwrap();
        assert_eq!(record.saves.len(), MAX_SNAPSHOTS);
        assert_eq!(record.older_saves, 1);
        assert!(!e.snapshot_path(editor_id, &first_id).unwrap().exists());
        let latest = record.saves.last().unwrap();
        assert_eq!(latest.version, hash(&bytes(33)));
        assert!(e.snapshot_bytes(&record, latest).is_ok());
    }
    #[test]
    fn damaged_snapshot_is_visible_and_refused_without_touching_the_live_document() {
        let state = tempfile::tempdir().unwrap();
        let e = Editors::new(state.path().into());
        e.set_enabled(true);
        let row = e
            .create_bound("root-one", &input(), &bytes(0), Some("chat-one"))
            .unwrap();
        let feed = settled(&e, &row, 1);
        let save = feed["rows"][0]["save"].clone();
        let path = e
            .snapshot_path(row["id"].as_str().unwrap(), save["id"].as_str().unwrap())
            .unwrap();
        std::fs::write(&path, bytes(9)).unwrap();
        let refreshed = e.saves("root-one", Some("chat-one"), &json!({})).unwrap();
        assert_eq!(refreshed["rows"][0]["snapshotAvailable"], false);
        let mut params = export(&feed["rows"][0]["editor"]);
        params["saveId"] = save["id"].clone();
        params["expectedSavedVersion"] = save["version"].clone();
        assert!(e.export_snapshot_bound("root-one", &params, None).is_err());
        assert_eq!(e.document(row["id"].as_str().unwrap()).unwrap(), bytes(1));
    }
    #[test]
    fn legacy_cards_without_snapshots_remain_readable_but_cannot_export_an_older_document() {
        let state = tempfile::tempdir().unwrap();
        let e = Editors::new(state.path().into());
        e.set_enabled(true);
        let row = e
            .create_bound("root-one", &input(), &bytes(0), Some("chat-one"))
            .unwrap();
        let feed = settled(&e, &row, 1);
        let id = row["id"].as_str().unwrap();
        let mut record = e.record(id).unwrap();
        let old = record.saves[0].clone();
        record.saves[0].snapshot_size = None;
        record.saves[0].snapshot_sha256 = None;
        record.saved_version = hash(&bytes(2));
        record.revision = 2;
        e.save(&record).unwrap();
        std::fs::write(e.path(id).unwrap(), bytes(2)).unwrap();
        let rows = e.saves("root-one", Some("chat-one"), &json!({})).unwrap();
        assert_eq!(rows["rows"][0]["snapshotAvailable"], false);
        let mut params = export(&feed["rows"][0]["editor"]);
        params["saveId"] = old.id.clone().into();
        params["expectedSavedVersion"] = old.version.clone().into();
        assert!(e.export_snapshot_bound("root-one", &params, None).is_err());
    }
    #[test]
    fn forgetting_an_editor_removes_its_historical_snapshot_directory() {
        let state = tempfile::tempdir().unwrap();
        let e = Editors::new(state.path().into());
        e.set_enabled(true);
        let row = e
            .create_bound("root-one", &input(), &bytes(0), Some("chat-one"))
            .unwrap();
        let feed = settled(&e, &row, 1);
        let id = row["id"].as_str().unwrap();
        assert!(e
            .snapshot_path(id, feed["rows"][0]["save"]["id"].as_str().unwrap())
            .unwrap()
            .exists());
        e.forget("root-one", &json!({"id":id,"expectedGameId":"game"}))
            .unwrap();
        assert!(!state.path().join("blender-editors").join(id).exists());
    }
    #[test]
    fn save_evidence_survives_restart_without_duplicate_events_and_original_chat_cannot_be_retargeted(
    ) {
        let state = tempfile::tempdir().unwrap();
        let e = Editors::new(state.path().into());
        e.set_enabled(true);
        let row = e
            .create_bound("root-one", &input(), &bytes(0), Some("chat-one"))
            .unwrap();
        let first = settled(&e, &row, 1);
        assert!(e
            .export_snapshot_bound(
                "root-one",
                &export(&first["rows"][0]["editor"]),
                Some("chat-two")
            )
            .is_err());
        assert!(e
            .export_snapshot_bound(
                "root-one",
                &export(&first["rows"][0]["editor"]),
                Some("chat-one")
            )
            .is_ok());
        assert_eq!(first["total"], 1);
        let save = first["rows"][0]["save"].clone();
        assert_eq!(save["revision"], 1);
        assert_eq!(save["version"], hash(&bytes(1)));
        assert_eq!(
            e.saves(
                "root-one",
                Some("chat-two"),
                &json!({"includeUnbound":true})
            )
            .unwrap()["total"],
            0
        );
        assert_eq!(
            e.saves("root-two", Some("chat-one"), &json!({})).unwrap()["total"],
            0
        );
        assert!(e
            .bind_chat(
                "root-one",
                Some("chat-two"),
                &json!({"id":row["id"],"expectedGameId":"game"})
            )
            .is_err());
        e.existing("root-one", &input()).unwrap();
        drop(e);
        let e = Editors::new(state.path().into());
        e.set_enabled(true);
        e.poll().unwrap();
        e.poll().unwrap();
        let restarted = e.saves("root-one", Some("chat-one"), &json!({})).unwrap();
        assert_eq!(restarted["rows"][0]["save"], save);
        assert_eq!(restarted["total"], 1);
        let second = settled(&e, &row, 2);
        assert_eq!(second["rows"][0]["save"]["status"], "superseded");
        assert_eq!(second["rows"][1]["save"]["status"], "waiting");
    }
    #[test]
    fn project_only_editors_require_an_explicit_one_way_chat_binding() {
        let (_state, e, row) = created();
        std::fs::write(e.path(row["id"].as_str().unwrap()).unwrap(), bytes(1)).unwrap();
        e.poll().unwrap();
        e.poll().unwrap();
        assert_eq!(
            e.saves("root-one", Some("chat-one"), &json!({})).unwrap()["total"],
            0
        );
        assert_eq!(e.saves("root-one", None, &json!({})).unwrap()["total"], 1);
        e.existing("root-one", &input()).unwrap();
        assert_eq!(
            e.record(row["id"].as_str().unwrap()).unwrap().session_id,
            None
        );
        let p = json!({"id":row["id"],"expectedGameId":"game","chatId":"forged"});
        assert!(e.bind_chat("root-one", None, &p).is_err());
        assert!(e.bind_chat("wrong-root", Some("chat-one"), &p).is_err());
        assert_eq!(
            e.bind_chat("root-one", Some("chat-one"), &p).unwrap()["chatId"],
            "chat-one"
        );
        assert!(e.bind_chat("root-one", Some("chat-two"), &p).is_err());
        assert_eq!(
            e.saves("root-one", Some("chat-one"), &json!({})).unwrap()["total"],
            1
        );
    }
    #[test]
    fn selected_save_review_pins_exact_result_and_never_completes_a_newer_save() {
        let state = tempfile::tempdir().unwrap();
        let e = Editors::new(state.path().into());
        e.set_enabled(true);
        let row = e
            .create_bound("root-one", &input(), &bytes(0), Some("chat-one"))
            .unwrap();
        let first = settled(&e, &row, 1);
        let mut p = export(&first["rows"][0]["editor"]);
        p["saveId"] = first["rows"][0]["save"]["id"].clone();
        let result = uuid::Uuid::new_v4().to_string();
        assert!(e
            .begin_save_review("root-one", Some("chat-two"), &p, &result)
            .is_err());
        e.begin_save_review("root-one", Some("chat-one"), &p, &result)
            .unwrap();
        assert!(e.dismiss_save("root-one", Some("chat-one"), &p).is_err());
        let second = settled(&e, &row, 2);
        assert_eq!(second["rows"][0]["save"]["resultId"], result);
        assert_eq!(second["rows"][1]["save"]["status"], "waiting");
        e.finish_save_review("root-one", Some("chat-one"), &p, &result)
            .unwrap();
        p["resultId"] = json!(uuid::Uuid::new_v4().to_string());
        assert!(e
            .close_save("root-one", Some("chat-one"), &p, "ready")
            .is_err());
        p["resultId"] = json!(result);
        assert!(e
            .close_save("root-one", Some("chat-one"), &p, "importing")
            .is_err());
        e.close_save("root-one", Some("chat-one"), &p, "import-uncertain")
            .unwrap();
        let closed = e.saves("root-one", Some("chat-one"), &json!({})).unwrap();
        assert_eq!(
            closed["rows"][0]["save"]["closedResultStatus"],
            "import-uncertain"
        );
        assert_eq!(closed["rows"][1]["save"]["status"], "waiting");
    }
    #[test]
    fn open_review_slots_require_explicit_inspection_and_closure_before_reuse() {
        let state = tempfile::tempdir().unwrap();
        let e = Editors::new(state.path().into());
        e.set_enabled(true);
        let row = e
            .create_bound("root-one", &input(), &bytes(0), Some("chat-one"))
            .unwrap();
        let feed = settled(&e, &row, 1);
        let id = row["id"].as_str().unwrap();
        let mut r = e.record(id).unwrap();
        for revision in 2..=MAX_SAVE_REVIEWS as u64 + 1 {
            r.saves.push(SaveEvent {
                id: uuid::Uuid::new_v4().to_string(),
                revision,
                version: r.saved_version.clone(),
                at: now(),
                status: SaveStatus::Waiting,
                result_id: None,
                reviewed_version: None,
                closed_result_status: None,
                snapshot_size: None,
                snapshot_sha256: None,
            });
        }
        r.revision = MAX_SAVE_REVIEWS as u64 + 1;
        for event in r.saves.iter_mut().take(MAX_SAVE_REVIEWS) {
            event.status = SaveStatus::Reviewing;
            event.result_id = Some(uuid::Uuid::new_v4().to_string());
            event.reviewed_version = Some(r.saved_version.clone());
        }
        e.save(&r).unwrap();
        let mut p = export(&feed["rows"][0]["editor"]);
        p["saveId"] = json!(r.saves.last().unwrap().id);
        assert!(e
            .begin_save_review(
                "root-one",
                Some("chat-one"),
                &p,
                &uuid::Uuid::new_v4().to_string()
            )
            .is_err());
        let first = &r.saves[0];
        let close =
            json!({"id":id,"saveId":first.id,"resultId":first.result_id,"expectedGameId":"game"});
        e.close_save("root-one", Some("chat-one"), &close, "interrupted")
            .unwrap();
        e.begin_save_review(
            "root-one",
            Some("chat-one"),
            &p,
            &uuid::Uuid::new_v4().to_string(),
        )
        .unwrap();
        assert_eq!(
            e.record(id)
                .unwrap()
                .saves
                .iter()
                .filter(|event| event.status == SaveStatus::Reviewing)
                .count(),
            MAX_SAVE_REVIEWS
        );
    }
    #[test]
    fn metadata_history_and_feed_do_not_read_or_validate_document_bodies() {
        let state = tempfile::tempdir().unwrap();
        let e = Editors::new(state.path().into());
        e.set_enabled(true);
        let row = e
            .create_bound("root-one", &input(), &bytes(0), Some("chat-one"))
            .unwrap();
        settled(&e, &row, 1);
        let id = row["id"].as_str().unwrap();
        // A body that export must reject is still metadata-present: polling treats availability
        // as byte validation. This counterexample fails if history calls document() again.
        std::fs::write(
            e.folder(id).unwrap().join("project.blend"),
            b"not-a-blender-body",
        )
        .unwrap();
        assert_eq!(
            e.history("root-one", "game").unwrap()["editors"][0]["available"],
            true
        );
        assert_eq!(
            e.saves("root-one", Some("chat-one"), &json!({})).unwrap()["rows"][0]["available"],
            true
        );
        assert!(e.document(id).is_err());
    }
    #[test]
    fn evidence_retention_evicts_only_terminal_observations_and_paging_rejects_status_changes() {
        let state = tempfile::tempdir().unwrap();
        let e = Editors::new(state.path().into());
        e.set_enabled(true);
        let row = e
            .create_bound("root-one", &input(), &bytes(0), Some("chat-one"))
            .unwrap();
        let first = settled(&e, &row, 1);
        let mut p = export(&first["rows"][0]["editor"]);
        p["saveId"] = first["rows"][0]["save"]["id"].clone();
        let result = uuid::Uuid::new_v4().to_string();
        e.begin_save_review("root-one", Some("chat-one"), &p, &result)
            .unwrap();
        // Seed bounded observations without a filesystem-heavy 256-save loop.
        let id = row["id"].as_str().unwrap();
        let mut r = e.record(id).unwrap();
        for revision in 2..=MAX_SAVE_EVENTS as u64 {
            r.saves.push(SaveEvent {
                id: uuid::Uuid::new_v4().to_string(),
                revision,
                version: r.saved_version.clone(),
                at: now(),
                status: SaveStatus::Superseded,
                result_id: None,
                reviewed_version: None,
                closed_result_status: None,
                snapshot_size: None,
                snapshot_sha256: None,
            });
        }
        r.revision = MAX_SAVE_EVENTS as u64;
        e.save(&r).unwrap();
        let feed = settled(&e, &row, 2);
        assert_eq!(feed["total"], MAX_SAVE_EVENTS);
        assert_eq!(feed["older"], 1);
        let r = e.record(id).unwrap();
        assert!(r.saves.iter().any(|event| event.id == p["saveId"]));
        let latest = r.saves.last().unwrap();
        let dismiss = json!({"id":id,"saveId":latest.id,"expectedGameId":"game"});
        e.dismiss_save("root-one", Some("chat-one"), &dismiss)
            .unwrap();
        assert!(e
            .saves(
                "root-one",
                Some("chat-one"),
                &json!({"offset":8,"generation":feed["generation"]})
            )
            .is_err());
        assert!(e
            .dismiss_save("root-one", Some("chat-one"), &dismiss)
            .is_err());
        assert!(e
            .saves("root-one", Some("chat-one"), &json!({"offset":-1}))
            .is_err());
    }
    #[cfg(unix)]
    #[test]
    fn retained_helper_matches_checked_out_plugin_source() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../blender-edit.py");
        if source.exists() {
            assert_eq!(HELPER, std::fs::read_to_string(source).unwrap());
        }
    }
    #[test]
    fn creation_and_reopen_retain_original_document_and_source() {
        let (_state, e, r) = created();
        let id = r["id"].as_str().unwrap();
        std::fs::write(e.path(id).unwrap(), bytes(1)).unwrap();
        let mut p = input();
        p["path"] = json!("assets/new.glb");
        p["expectedVersion"] = json!("b".repeat(64));
        let reopened = e.existing("root-one", &p).unwrap().unwrap();
        assert_eq!(reopened["id"], r["id"]);
        assert_eq!(reopened["sourcePath"], "assets/crate.glb");
        assert_eq!(e.document(id).unwrap(), bytes(1));
        assert!(e.existing("other-root", &p).unwrap().is_none());
    }
    #[test]
    fn recovery_discovery_is_workspace_bound_without_a_readable_game_model() {
        let (_state, e, _r) = created();
        let mut p = input();
        p["expectedGameId"] = json!("another-game");
        e.create("root-one", &p, &bytes(0)).unwrap();
        e.create("other-root", &input(), &bytes(0)).unwrap();
        assert_eq!(
            e.history("root-one", "").unwrap()["editors"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            e.history("root-one", "game").unwrap()["editors"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(e.history("no-root", "").unwrap()["editors"]
            .as_array()
            .unwrap()
            .is_empty());
    }
    #[test]
    fn reopen_requires_custody_but_does_not_read_the_game_model() {
        let (_state, e, r) = created();
        let p = json!({"id":r["id"],"expectedGameId":"game"});
        assert_eq!(
            e.reopen("root-one", &p).unwrap()["sourcePath"],
            "assets/crate.glb"
        );
        assert!(e.reopen("another-root", &p).is_err());
        assert!(e
            .reopen("root-one", &json!({"id":r["id"],"expectedGameId":"other"}))
            .is_err());
        std::fs::remove_file(e.path(r["id"].as_str().unwrap()).unwrap()).unwrap();
        assert!(e.reopen("root-one", &p).is_err());
    }
    #[test]
    fn atomic_save_needs_two_equal_byte_observations_and_restart_resumes_without_replay() {
        let (state, e, r) = created();
        let id = r["id"].as_str().unwrap();
        let doc = e.path(id).unwrap();
        let temp = doc.with_file_name("save.tmp");
        std::fs::write(&temp, bytes(1)).unwrap();
        std::fs::rename(temp, &doc).unwrap();
        e.poll().unwrap();
        assert_eq!(
            e.history("root-one", "game").unwrap()["editors"][0]["revision"],
            0
        );
        std::fs::write(&doc, bytes(2)).unwrap();
        e.poll().unwrap();
        assert_eq!(e.record(id).unwrap().revision, 0);
        e.poll().unwrap();
        assert_eq!(e.record(id).unwrap().revision, 1);
        e.poll().unwrap();
        assert_eq!(e.record(id).unwrap().revision, 1);
        std::fs::write(doc, bytes(3)).unwrap();
        drop(e);
        let restarted = Editors::new(state.path().into());
        restarted.set_enabled(true);
        restarted.poll().unwrap();
        assert_eq!(restarted.record(id).unwrap().revision, 1);
        restarted.poll().unwrap();
        assert_eq!(restarted.record(id).unwrap().revision, 2);
    }
    #[test]
    fn export_hashes_the_actual_snapshot_and_rejects_every_custody_mismatch() {
        let (_state, e, r) = created();
        let p = export(&r);
        assert_eq!(e.export_snapshot("root-one", &p).unwrap().0, bytes(0));
        assert!(e.export_snapshot("another-root", &p).is_err());
        for key in [
            "thing",
            "expectedGameId",
            "path",
            "expectedVersion",
            "expectedSavedVersion",
        ] {
            let mut changed = p.clone();
            changed[key] = json!("changed");
            assert!(e.export_snapshot("root-one", &changed).is_err(), "{key}");
        }
        std::fs::write(e.path(r["id"].as_str().unwrap()).unwrap(), bytes(1)).unwrap();
        assert!(e.export_snapshot("root-one", &p).is_err());
    }
    #[test]
    fn expired_watches_stay_inert_until_an_explicit_reopen() {
        let (_state, e, r) = created();
        let id = r["id"].as_str().unwrap();
        let mut record = e.record(id).unwrap();
        record.touched_at = now() - WATCH_SECONDS - 1;
        e.save(&record).unwrap();
        std::fs::write(e.path(id).unwrap(), bytes(1)).unwrap();
        e.poll().unwrap();
        e.poll().unwrap();
        assert_eq!(e.record(id).unwrap().revision, 0);
        e.existing("root-one", &input()).unwrap();
        e.poll().unwrap();
        e.poll().unwrap();
        assert_eq!(e.record(id).unwrap().revision, 1);
    }
    #[test]
    fn cleanup_is_scoped_explicit_and_preserves_unrecognized_files() {
        let (_state, e, r) = created();
        let id = r["id"].as_str().unwrap();
        let p = json!({"id":id,"expectedGameId":"game"});
        assert!(e.forget("another-root", &p).is_err());
        assert!(e
            .forget("root-one", &json!({"id":id,"expectedGameId":"other"}))
            .is_err());
        let unknown = e.folder(id).unwrap().join("project.blend1");
        std::fs::write(&unknown, b"owner backup").unwrap();
        assert!(e.forget("root-one", &p).is_err());
        assert!(e.path(id).is_ok());
        std::fs::remove_file(unknown).unwrap();
        e.forget("root-one", &p).unwrap();
        assert!(e.ids().unwrap().is_empty());
    }
    #[cfg(unix)]
    #[test]
    fn linked_documents_and_substituted_editor_directories_are_refused() {
        use std::os::unix::fs::symlink;
        let (state, e, r) = created();
        let id = r["id"].as_str().unwrap();
        let doc = e.path(id).unwrap();
        let outside = state.path().join("outside.blend");
        std::fs::write(&outside, bytes(1)).unwrap();
        std::fs::remove_file(&doc).unwrap();
        symlink(&outside, &doc).unwrap();
        assert!(e.document(id).is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), bytes(1));
        std::fs::remove_file(&doc).unwrap();
        let folder = e.folder(id).unwrap();
        let moved = state.path().join("moved");
        std::fs::rename(&folder, &moved).unwrap();
        symlink(&moved, &folder).unwrap();
        assert!(e.record(id).is_err());
        assert!(e.ids().is_err());
    }
    #[test]
    fn unknown_editor_reads_do_not_allocate_storage() {
        let (_state, e, _r) = created();
        for _ in 0..20 {
            let id = uuid::Uuid::new_v4().to_string();
            assert!(e.record(&id).is_err());
            assert!(e.document(&id).is_err());
        }
        assert_eq!(e.ids().unwrap().len(), 1);
    }
    #[test]
    fn bounded_storage_never_evicts_an_edit_to_admit_another() {
        let (_state, e, r) = created();
        for n in 1..MAX_EDITORS {
            let mut p = input();
            p["thing"] = json!(format!("thing-{n}"));
            e.create("root-one", &p, &bytes(0)).unwrap();
        }
        assert!(e.create("root-one", &input(), &bytes(0)).is_err());
        assert_eq!(e.ids().unwrap().len(), MAX_EDITORS);
        assert!(e.path(r["id"].as_str().unwrap()).is_ok());
    }
}
