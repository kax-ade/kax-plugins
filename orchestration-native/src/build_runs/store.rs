use super::*;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    runs: Vec<Run>,
}

impl Document {
    fn validate(&self) -> Result<()> {
        if self.version != VERSION {
            return Err(invalid("unsupported journal version"));
        }
        if self.runs.len() > MAX_RUNS {
            return Err(Error::Capacity);
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut operations = std::collections::BTreeSet::new();
        let mut roots = std::collections::BTreeSet::new();
        let mut root_handles = std::collections::HashSet::new();
        let mut sessions = std::collections::BTreeSet::new();
        for run in &self.runs {
            run.validate()?;
            // Validate aliases when the project exists, but keep exact retry/recovery possible
            // after deletion. A stored project replaced with a link is corruption, not a new root.
            match std::fs::canonicalize(&run.canonical_root) {
                Ok(root)
                    if !root.is_dir() || root.to_str() != Some(run.canonical_root.as_str()) =>
                {
                    return Err(invalid("stored project root is no longer canonical"));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            match std::fs::canonicalize(&run.admission.project_root) {
                Ok(requested) => {
                    if !requested.is_dir() {
                        return Err(invalid("admitted project root is no longer a directory"));
                    }
                    if requested.to_str() != Some(run.canonical_root.as_str()) {
                        match same_file::is_same_file(&requested, &run.canonical_root) {
                            Ok(true) => {}
                            Ok(false) => {
                                return Err(invalid(
                                    "custody root disagrees with immutable admission",
                                ));
                            }
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                return Err(invalid(
                                    "custody root disappeared while admission resolves elsewhere",
                                ));
                            }
                            Err(error) => return Err(error.into()),
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            if !ids.insert(run.id) || !operations.insert(run.admission.operation_id) {
                return Err(invalid("duplicate run or operation identity"));
            }
            if run.phase != Phase::Closed {
                if !roots.insert(&run.canonical_root) {
                    return Err(invalid("duplicate project custody"));
                }
                match same_file::Handle::from_path(&run.canonical_root) {
                    Ok(handle) => {
                        if !root_handles.insert(handle) {
                            return Err(invalid("aliased project custody"));
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            for session in run.sessions.keys() {
                if !sessions.insert(session) {
                    return Err(invalid("session belongs to multiple runs"));
                }
                if self
                    .runs
                    .iter()
                    .any(|other| &other.admission.conversation_session_id == session)
                {
                    return Err(invalid("run session is also a conversation identity"));
                }
            }
        }
        Ok(())
    }
}

/// One shared custody authority, independent of a daemon's selected state directory. This is an
/// unregistered library; production wiring must select the same OS-user-wide path for all daemons.
#[derive(Clone, Debug)]
pub struct RunStore {
    authority: PathBuf,
    runtime_owner: Uuid,
}

impl RunStore {
    /// Create/open a private authority. Tests use an owned temporary authority; no home is touched.
    ///
    /// # Errors
    /// An inaccessible, linked, non-directory or non-private authority path.
    pub fn open(authority: impl AsRef<Path>, runtime_owner: Uuid) -> Result<Self> {
        if runtime_owner.is_nil() {
            return Err(invalid("runtime owner must be a host-generated identity"));
        }
        let authority = authority.as_ref();
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        match builder.create(authority) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let metadata = std::fs::symlink_metadata(authority)?;
        if !metadata.file_type().is_dir() {
            return Err(invalid("custody authority must be a real directory"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if metadata.permissions().mode() & 0o077 != 0 {
                return Err(invalid("custody authority must be private"));
            }
        }
        Ok(Self {
            authority: std::fs::canonicalize(authority)?,
            runtime_owner,
        })
    }

    // Windows exercises the cooperative state machine and real locks only. This test-only
    // constructor cannot authorize production spending or establish machine-crash durability.
    #[cfg(test)]
    pub(super) fn open_for_test(authority: impl AsRef<Path>, runtime_owner: Uuid) -> Result<Self> {
        Self::open(authority, runtime_owner)
    }

    /// Read only committed validated state. Malformed or newer state is never treated as empty.
    ///
    /// # Errors
    /// Custody storage or validation errors.
    pub fn list(&self) -> Result<Vec<Run>> {
        let _lock = self.lock()?;
        Ok(self.load()?.runs)
    }

    /// Persist exclusive project custody before the caller may perform any execution side effect.
    /// A retry of the identical operation returns its original run, including terminal runs.
    ///
    /// # Errors
    /// Conflicting/idempotency-mismatched admission, capacity, validation or durable I/O failures.
    pub fn reserve(&self, admission: Admission) -> Result<Run> {
        admission.validate()?;
        let _lock = self.lock()?;
        let mut document = self.load()?;
        if let Some(prior) = document
            .runs
            .iter()
            .find(|run| run.admission.operation_id == admission.operation_id)
        {
            return if prior.admission == admission {
                self.confirm_publication(&document)?;
                Ok(prior.clone())
            } else {
                Err(invalid("operation retry changed immutable admission"))
            };
        }
        if let Some(prior) = self.archived(admission.operation_id)? {
            return if prior.admission == admission {
                self.archive(&prior)?;
                Ok(prior)
            } else {
                Err(invalid("archived retry changed immutable admission"))
            };
        }
        let root = std::fs::canonicalize(&admission.project_root)?;
        if !root.is_dir() {
            return Err(invalid("project root must be an existing directory"));
        }
        let canonical_root = root
            .to_str()
            .ok_or_else(|| invalid("project root must be UTF-8"))?
            .to_owned();
        let root_handle = same_file::Handle::from_path(&root)?;
        for run in document
            .runs
            .iter()
            .filter(|run| run.phase != Phase::Closed)
        {
            if run.canonical_root == canonical_root {
                return Err(Error::Occupied);
            }
            match same_file::Handle::from_path(&run.canonical_root) {
                Ok(prior) if prior == root_handle => return Err(Error::Occupied),
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        if document.runs.len() >= MAX_RUNS {
            for closed in document.runs.iter().filter(|run| {
                run.phase == Phase::Closed && run.admission.purpose == Purpose::Coordinator
            }) {
                self.archive(closed)?;
            }
            document.runs.retain(|run| {
                run.phase != Phase::Closed || run.admission.purpose != Purpose::Coordinator
            });
            if document.runs.len() >= MAX_RUNS {
                return Err(Error::Capacity);
            }
        }
        let mut run = Run {
            id: Uuid::new_v4(),
            generation: 1,
            revision: 0,
            runtime_owner: self.runtime_owner,
            admission,
            canonical_root,
            phase: Phase::Reserved,
            clock: ClockState::default(),
            wait_reason: None,
            outcome: None,
            sessions: BTreeMap::new(),
            journal: Vec::new(),
            omitted_events: 0,
            wrap_requested: false,
        };
        run.event(EventKind::Reserved)?;
        document.runs.push(run.clone());
        self.publish(&document)?;
        Ok(run)
    }

    /// Reconcile an uncertain publication without repeating its state transition. Success means
    /// the exact expected revision was read, its file synced and its parent synced where supported.
    /// A stale receipt never authorizes execution; callers must inspect/reconcile newer state.
    ///
    /// # Errors
    /// Stale expected revision, validation or synchronization failure.
    pub fn confirm_durable(&self, expected: Fence) -> Result<Run> {
        let _lock = self.lock()?;
        let document = self.load()?;
        let run = document
            .runs
            .iter()
            .find(|run| run.fence() == expected)
            .ok_or(Error::Stale)?;
        self.confirm_publication(&document)?;
        Ok(run.clone())
    }

    fn confirm_publication(&self, _document: &Document) -> Result<()> {
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        no_follow(&mut options);
        let file = options.open(self.authority.join("journal.json"))?;
        validate_file(&file)?;
        file.sync_all()?;
        #[cfg(unix)]
        File::open(&self.authority)?
            .sync_all()
            .map_err(|source| Error::DurabilityUncertain {
                expected: _document.runs.iter().map(Run::fence).collect(),
                source,
            })?;
        Ok(())
    }

    /// Commit one generation/revision-fenced state transition, never mutating on a refused change.
    ///
    /// Close requires the trusted native caller to have actually settled every recorded session.
    /// The exact session set is durably retained as a caller assertion, never process proof.
    /// `DurabilityUncertain` means replacement occurred: reconcile its expected revisions before
    /// dispatch, release or retry. Every other publication error precedes replacement.
    ///
    /// # Errors
    /// A stale fence, invalid transition, corruption, capacity or durable I/O failure.
    pub fn change(&self, fence: Fence, change: Change) -> Result<Run> {
        let _lock = self.lock()?;
        let mut document = self.load()?;
        let run = document
            .runs
            .iter_mut()
            .find(|run| run.id == fence.id)
            .ok_or(Error::Stale)?;
        if run.runtime_owner != self.runtime_owner
            || run.generation != fence.generation
            || run.revision != fence.revision
        {
            return Err(Error::Stale);
        }
        apply(run, change)?;
        let result = run.clone();
        self.publish(&document)?;
        Ok(result)
    }

    /// Trusted native caller asserts manual cleanup of every recorded interrupted build writer.
    /// This closes at the original time ceiling; it cannot resume or recover uncertain budget.
    pub fn abandon_interrupted_build(
        &self,
        fence: Fence,
        prior_runtime: Uuid,
        settled_sessions: Vec<String>,
    ) -> Result<Run> {
        let _lock = self.lock()?;
        let mut document = self.load()?;
        let run = document
            .runs
            .iter_mut()
            .find(|run| run.fence() == fence && run.runtime_owner == prior_runtime)
            .ok_or(Error::Stale)?;
        if run.admission.purpose != Purpose::Build || run.phase != Phase::RecoveryRequired {
            return Err(Error::Phase);
        }
        run.runtime_owner = self.runtime_owner;
        apply(run, Change::AbandonInterrupted { settled_sessions })?;
        let result = run.clone();
        self.publish(&document)?;
        Ok(result)
    }

    /// Explicit local-owner reconciliation of coordinator custody after manual process cleanup.
    /// The exact receipt set is an audited caller assertion, never an observed shutdown claim.
    /// Timed builds cannot use this escape hatch or recover spendable time through it.
    pub fn reconcile_coordinator(
        &self,
        fence: Fence,
        prior_runtime: Uuid,
        settled_sessions: Vec<String>,
    ) -> Result<Run> {
        let _lock = self.lock()?;
        let mut document = self.load()?;
        let run = document
            .runs
            .iter_mut()
            .find(|run| run.fence() == fence)
            .ok_or(Error::Stale)?;
        if run.runtime_owner != prior_runtime
            || run.admission.purpose != Purpose::Coordinator
            || run.phase == Phase::Closed
        {
            return Err(Error::Phase);
        }
        let unique: std::collections::BTreeSet<_> = settled_sessions.iter().collect();
        if unique.len() != settled_sessions.len() || unique != run.sessions.keys().collect() {
            return Err(invalid(
                "reconciliation requires the exact recorded session set",
            ));
        }
        run.generation = run
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("generation exhausted"))?;
        run.runtime_owner = self.runtime_owner;
        run.phase = Phase::Closed;
        run.outcome = Some(Outcome::Abandoned);
        run.wait_reason = None;
        run.clock = ClockState::default();
        run.event(EventKind::CoordinatorReconciled)?;
        run.journal.last_mut().unwrap().settled_sessions = Some(settled_sessions);
        run.validate()?;
        let result = run.clone();
        self.publish(&document)?;
        Ok(result)
    }

    /// Explicit boot repair after the caller has established exclusive runtime ownership. It
    /// never starts/stops processes. All interrupted custody stays held; uncertain resume refuses.
    ///
    /// # Errors
    /// Storage, counter or validation failures. Repeating repair adds no second interruption.
    pub fn recover_interrupted(&self, dead_runtime: Uuid) -> Result<Vec<Run>> {
        if dead_runtime.is_nil() || dead_runtime == self.runtime_owner {
            return Err(invalid(
                "recovery must name a separately reconciled prior runtime",
            ));
        }
        let _lock = self.lock()?;
        let mut document = self.load()?;
        let mut changed = false;
        for run in &mut document.runs {
            if run.runtime_owner == dead_runtime
                && matches!(
                    run.phase,
                    Phase::Reserved | Phase::Active | Phase::Waiting | Phase::WrappingUp
                )
            {
                if matches!(run.phase, Phase::Active | Phase::WrappingUp) {
                    run.clock.uncertain = true;
                }
                run.phase = Phase::RecoveryRequired;
                run.wait_reason = None;
                run.generation = run
                    .generation
                    .checked_add(1)
                    .ok_or_else(|| invalid("generation overflow"))?;
                run.event(EventKind::RecoveryRequired)?;
                changed = true;
            }
        }
        if changed {
            self.publish(&document)?;
        } else if !document.runs.is_empty() {
            self.confirm_publication(&document)?;
        }
        Ok(document.runs)
    }

    /// Transfer a clean paused record only after the caller has proven the old runtime dead and
    /// every attributed writer settled. This assertion is a registration precondition, not a
    /// liveness probe. Adoption preserves pause/blockers and budget; it never dispatches work.
    ///
    /// # Errors
    /// Stale ownership/fence, non-paused state or publication errors.
    pub fn adopt_paused(&self, fence: Fence, dead_runtime: Uuid) -> Result<Run> {
        if dead_runtime.is_nil() || dead_runtime == self.runtime_owner {
            return Err(invalid("adoption must name a reconciled prior runtime"));
        }
        let _lock = self.lock()?;
        let mut document = self.load()?;
        let run = document
            .runs
            .iter_mut()
            .find(|run| run.id == fence.id)
            .ok_or(Error::Stale)?;
        if run.runtime_owner != dead_runtime || run.fence() != fence {
            return Err(Error::Stale);
        }
        if run.phase != Phase::Paused || run.clock.uncertain {
            return Err(Error::Phase);
        }
        run.runtime_owner = self.runtime_owner;
        run.generation = run
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("generation overflow"))?;
        run.clock.active_sample_ms = 0;
        run.event(EventKind::PausedAdopted)?;
        let result = run.clone();
        self.publish(&document)?;
        Ok(result)
    }

    fn lock(&self) -> Result<File> {
        let path = self.authority.join("journal.lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        no_follow(&mut options);
        let file = options.open(path)?;
        validate_file(&file)?;
        file.lock()?;
        Ok(file)
    }

    fn load(&self) -> Result<Document> {
        let path = self.authority.join("journal.json");
        let mut options = OpenOptions::new();
        options.read(true);
        no_follow(&mut options);
        let file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let document = Document {
                    version: VERSION,
                    runs: Vec::new(),
                };
                self.validate_archived_attribution(&document)?;
                return Ok(document);
            }
            Err(error) => return Err(error.into()),
        };
        validate_file(&file)?;
        let mut bytes = Vec::new();
        file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_BYTES {
            return Err(Error::Capacity);
        }
        let document: Document = serde_json::from_slice(&bytes)
            .map_err(|_| invalid("unreadable or malformed committed journal"))?;
        document.validate()?;
        self.validate_archived_attribution(&document)?;
        Ok(document)
    }

    fn validate_archived_attribution(&self, document: &Document) -> Result<()> {
        let mut archived_sessions = std::collections::BTreeSet::new();
        let mut archived_conversations = std::collections::BTreeSet::new();
        let mut archived_ids = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(&self.authority)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(operation) = name
                .to_str()
                .and_then(|s| s.strip_prefix("closed-"))
                .and_then(|s| s.strip_suffix(".json"))
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            let archived = self
                .archived(operation)?
                .ok_or_else(|| invalid("archived custody disappeared"))?;
            if !archived_ids.insert(archived.id)
                || archived_sessions.contains(&archived.admission.conversation_session_id)
            {
                return Err(invalid("archives have conflicting run attribution"));
            }
            archived_conversations.insert(archived.admission.conversation_session_id.clone());
            for session in archived.sessions.keys() {
                if !archived_sessions.insert(session.clone())
                    || archived_conversations.contains(session)
                {
                    return Err(invalid("archives have conflicting session attribution"));
                }
            }
            for run in &document.runs {
                if run.id == archived.id {
                    if run != &archived {
                        return Err(invalid("archived custody disagrees with retained journal"));
                    }
                    continue;
                }
                if run.admission.operation_id == archived.admission.operation_id
                    || run.sessions.keys().any(|session| {
                        archived.sessions.contains_key(session)
                            || session == &archived.admission.conversation_session_id
                    })
                    || archived
                        .sessions
                        .contains_key(&run.admission.conversation_session_id)
                {
                    return Err(invalid(
                        "archived custody has conflicting session attribution",
                    ));
                }
            }
        }
        Ok(())
    }

    fn archived(&self, operation: Uuid) -> Result<Option<Run>> {
        let mut options = OpenOptions::new();
        options.read(true);
        no_follow(&mut options);
        let file = match options.open(self.authority.join(format!("closed-{operation}.json"))) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        validate_file(&file)?;
        let mut bytes = vec![];
        file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_BYTES {
            return Err(Error::Capacity);
        }
        let run: Run = serde_json::from_slice(&bytes)
            .map_err(|_| invalid("malformed archived coordinator custody"))?;
        run.validate()?;
        if run.admission.operation_id != operation
            || run.phase != Phase::Closed
            || run.admission.purpose != Purpose::Coordinator
        {
            return Err(invalid("invalid archived coordinator identity"));
        }
        Ok(Some(run))
    }
    fn archive(&self, run: &Run) -> Result<()> {
        run.validate()?;
        if let Some(existing) = self.archived(run.admission.operation_id)? {
            if existing != *run {
                return Err(invalid("archived custody disagrees with retained journal"));
            }
            let mut options = OpenOptions::new();
            // Windows `FlushFileBuffers` (`sync_all`) requires write access even when no bytes are written.
            options.read(true).write(true);
            no_follow(&mut options);
            let file = options.open(
                self.authority
                    .join(format!("closed-{}.json", run.admission.operation_id)),
            )?;
            validate_file(&file)?;
            file.sync_all()?;
            #[cfg(unix)]
            File::open(&self.authority)?.sync_all()?;
            return Ok(());
        }
        let bytes = serde_json::to_vec(run).map_err(|_| invalid("archive serialization failed"))?;
        if bytes.len() > MAX_BYTES {
            return Err(Error::Capacity);
        }
        let mut scratch = tempfile::NamedTempFile::new_in(&self.authority)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            scratch
                .as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        scratch.write_all(&bytes)?;
        scratch.as_file().sync_all()?;
        scratch
            .persist(
                self.authority
                    .join(format!("closed-{}.json", run.admission.operation_id)),
            )
            .map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(&self.authority)?.sync_all()?;
        Ok(())
    }

    fn publish(&self, document: &Document) -> Result<()> {
        self.publish_with_sync(document, || {
            #[cfg(unix)]
            File::open(&self.authority)?.sync_all()?;
            Ok(())
        })
    }

    fn publish_with_sync(
        &self,
        document: &Document,
        sync_parent: impl FnOnce() -> std::io::Result<()>,
    ) -> Result<()> {
        document.validate()?;
        self.validate_archived_attribution(document)?;
        let bytes =
            serde_json::to_vec(document).map_err(|_| invalid("journal serialization failed"))?;
        if bytes.len() > MAX_BYTES {
            return Err(Error::Capacity);
        }
        let mut scratch = tempfile::NamedTempFile::new_in(&self.authority)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            scratch
                .as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        scratch.write_all(&bytes)?;
        scratch.as_file().sync_all()?;
        // NamedTempFile owns a unique create-new sibling and removes it on any pre-publish error.
        scratch
            .persist(self.authority.join("journal.json"))
            .map_err(|error| error.error)?;
        sync_parent().map_err(|source| Error::DurabilityUncertain {
            expected: document.runs.iter().map(Run::fence).collect(),
            source,
        })?;
        Ok(())
    }
}

// The authority and its ancestors must remain controlled by the OS user. These flags refuse
// a leaf link during open itself; handle metadata checks avoid a check-then-follow race.
fn no_follow(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
}

fn validate_file(file: &File) -> Result<()> {
    let metadata = file.metadata()?;
    if !metadata.file_type().is_file() {
        return Err(invalid("custody state and lock must be regular files"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(invalid("custody state and lock must be private"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if metadata.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err(invalid("custody state and lock must not be reparse points"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod publication_tests {
    use super::*;

    #[test]
    fn archives_are_cross_validated_even_without_an_active_document() {
        let dir = tempfile::tempdir().unwrap();
        let store = RunStore::open(dir.path().join("custody"), Uuid::new_v4()).unwrap();
        let mut request = crate::build_runs::tests::admission(&dir.path().join("project"));
        request.purpose = Purpose::Coordinator;
        let run = store.reserve(request).unwrap();
        let run = store
            .change(
                run.fence(),
                Change::RecordSession {
                    session_id: "archived-worker".into(),
                    role: SessionRole::Lead {},
                },
            )
            .unwrap();
        let run = store
            .change(
                run.fence(),
                Change::Close {
                    active_ms: 0,
                    outcome: Outcome::Stopped,
                    settled_sessions: vec!["archived-worker".into()],
                },
            )
            .unwrap();
        store.archive(&run).unwrap();
        let mut conflicting = run.clone();
        conflicting.id = Uuid::new_v4();
        conflicting.admission.operation_id = Uuid::new_v4();
        conflicting.validate().unwrap();
        store.archive(&conflicting).unwrap();
        assert!(store.list().is_err());
        std::fs::remove_file(store.authority.join("journal.json")).unwrap();
        assert!(store.list().is_err());
    }

    #[test]
    fn post_replace_sync_failure_reports_expected_committed_revision() {
        let dir = tempfile::tempdir().unwrap();
        let store = RunStore::open(dir.path().join("custody"), Uuid::new_v4()).unwrap();
        let request = crate::build_runs::tests::admission(&dir.path().join("project"));
        let run = store.reserve(request).unwrap();
        let _lock = store.lock().unwrap();
        let mut document = store.load().unwrap();
        apply(
            &mut document.runs[0],
            Change::RecordSession {
                session_id: "lead".into(),
                role: SessionRole::Lead {},
            },
        )
        .unwrap();
        let expected = document.runs[0].fence();
        let error = store
            .publish_with_sync(&document, || {
                Err(std::io::Error::other("injected directory sync failure"))
            })
            .unwrap_err();
        match error {
            Error::DurabilityUncertain {
                expected: receipts, ..
            } => assert!(receipts.contains(&expected)),
            other => panic!("wrong error: {other}"),
        }
        assert_ne!(run.fence(), expected);
        assert_eq!(store.load().unwrap().runs[0].fence(), expected);
        drop(_lock);
        assert!(matches!(
            store.confirm_durable(run.fence()),
            Err(Error::Stale)
        ));
        assert_eq!(store.confirm_durable(expected).unwrap().fence(), expected);
    }
}
