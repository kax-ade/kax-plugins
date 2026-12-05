//! Native human-input receipts and the short fence shared with paid dispatch.
//! Manager callbacks take only `fence`; disk and ledger work runs in the ordered worker.
#![allow(dead_code)] // exercised by gear_zero_input_runtime_tests pending live daemon wiring
use crate::{asset_studio::StudioError, gear_zero_allowance as allowance, gear_zero_api::digest};
use cadre_daemon::input_provenance::{InputBinding, InputDelivery, InputObserver};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::{Duration, Instant},
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, StudioError>;
const MAX_BYTES: usize = 8 * 1024 * 1024;
fn fail() -> StudioError {
    StudioError::new("MESSAGE_ALLOWANCE_UNAVAILABLE", "Message funding is paused. Resolve pending deliveries and review the accepted message again; no input or paid request is resent.")
}
fn storage() -> StudioError {
    StudioError::new("INPUT_RECEIPT_STORAGE", "Native message receipt storage is unavailable or full. No reviewed message was submitted. Ordinary sending remains available without a message grant.")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Receipt {
    pub id: Uuid,
    pub runtime: Uuid,
    pub plugin_generation: u64,
    pub epoch: u64,
    pub scope: allowance::Scope,
    pub owner: String,
    pub machine: String,
    pub text: String,
    pub sha256: String,
    pub authorization: String,
    pub limit: u64,
    pub created: i64,
    pub status: Status,
    pub revoked: bool,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Status {
    Pending,
    Accepted,
    Uncertain,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Stored {
    version: u32,
    sessions: Vec<String>,
    receipts: Vec<Receipt>,
}
impl Stored {
    fn validate(&self) -> Result<()> {
        if self.version != 1
            || self.sessions.len() > 64
            || self.receipts.len() > 512
            || self
                .sessions
                .iter()
                .enumerate()
                .any(|(i, s)| s.is_empty() || s.len() > 256 || self.sessions[..i].contains(s))
            || self.receipts.iter().enumerate().any(|(i, r)| {
                r.id.is_nil()
                    || r.runtime.is_nil()
                    || !r.scope.valid()
                    || r.scope.message != Some(r.id)
                    || r.scope.build.is_some()
                    || r.text.is_empty()
                    || r.text.len() > 32768
                    || r.limit > 200
                    || r.sha256 != digest(r.text.as_bytes())
                    || r.created <= 0
                    || r.created.checked_add(3600).is_none()
                    || r.authorization.len() != 64
                    || !r.authorization.bytes().all(|c| c.is_ascii_hexdigit())
                    || r.owner.is_empty()
                    || r.owner.len() > 256
                    || r.machine.is_empty()
                    || r.machine.len() > 256
                    || self.receipts[..i].iter().any(|old| old.id == r.id)
            })
        {
            return Err(storage());
        }
        Ok(())
    }
}
struct Store {
    directory: PathBuf,
    gate: Mutex<()>,
    runtime_lock: Option<File>,
}
impl Drop for Store {
    fn drop(&mut self) {
        if let Some(lock) = &self.runtime_lock {
            let _ = lock.unlock();
        }
    }
}
impl Store {
    fn new(state: &Path) -> Self {
        let directory = state.join("gear-zero-input");
        let runtime_lock = (|| {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&directory).ok()?;
            if !std::fs::symlink_metadata(&directory)
                .ok()?
                .file_type()
                .is_dir()
            {
                return None;
            }
            let mut options = File::options();
            options.read(true).write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }
            let lock = options.open(directory.join("runtime.lock")).ok()?;
            lock.try_lock().ok()?;
            Some(lock)
        })();
        Self {
            directory,
            gate: Mutex::new(()),
            runtime_lock,
        }
    }
    fn transact<T>(&self, write: bool, action: impl FnOnce(&mut Stored) -> Result<T>) -> Result<T> {
        let _guard = self.gate.lock().map_err(|_| storage())?;
        if self.runtime_lock.is_none() {
            return Err(storage());
        }
        let path = self.directory.join("receipts.json");
        let marker = self.directory.join("initialized");
        let mut state = match std::fs::symlink_metadata(&path) {
            Ok(meta) => {
                if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_BYTES as u64
                {
                    return Err(storage());
                }
                let mut bytes = Vec::new();
                File::open(&path)
                    .map_err(|_| storage())?
                    .take(MAX_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| storage())?;
                if bytes.len() > MAX_BYTES {
                    return Err(storage());
                }
                serde_json::from_slice::<Stored>(&bytes).map_err(|_| storage())?
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && !marker.try_exists().map_err(|_| storage())? =>
            {
                Stored {
                    version: 1,
                    ..Stored::default()
                }
            }
            Err(_) => return Err(storage()),
        };
        state.validate()?;
        let value = action(&mut state)?;
        if write {
            state.validate()?;
            let bytes = serde_json::to_vec(&state).map_err(|_| storage())?;
            if bytes.len() > MAX_BYTES {
                return Err(storage());
            }
            let mut options = File::options();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&marker) {
                Ok(file) => file.sync_all().map_err(|_| storage())?,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !std::fs::symlink_metadata(&marker)
                        .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
                    {
                        return Err(storage());
                    }
                }
                Err(_) => return Err(storage()),
            }
            let mut tmp =
                tempfile::NamedTempFile::new_in(&self.directory).map_err(|_| storage())?;
            tmp.write_all(&bytes)
                .and_then(|()| tmp.as_file().sync_all())
                .map_err(|_| storage())?;
            tmp.persist(path).map_err(|_| storage())?;
            #[cfg(unix)]
            File::open(&self.directory)
                .and_then(|file| file.sync_all())
                .map_err(|_| storage())?;
        }
        Ok(value)
    }
}

#[derive(Default)]
struct Session {
    incarnation: Arc<()>,
    durable: bool,
    message: bool,
    binding: Option<InputBinding>,
    fence: u64,
    active: Option<Uuid>,
    latest: Option<Uuid>,
    unresolved: HashMap<Uuid, Vec<Option<Uuid>>>,
    ambiguous: bool,
    unavailable: bool,
}
#[derive(Default)]
pub(crate) struct Fence {
    sessions: HashMap<String, Session>,
    standing: HashMap<String, Weak<()>>,
    enabled: bool,
    unavailable: bool,
}
struct Accepted {
    incarnation: Arc<()>,
    delivery: InputDelivery,
    receipts: Vec<Option<Uuid>>,
    fence: u64,
    eligible: bool,
    status: Status,
}
pub(crate) struct Controller {
    runtime: Uuid,
    store: Store,
    pub journal: Arc<allowance::Journal>,
    fence: Mutex<Fence>,
    sender: tokio::sync::mpsc::Sender<Accepted>,
    receiver: Mutex<Option<tokio::sync::mpsc::Receiver<Accepted>>>,
    proposals: Mutex<HashMap<Uuid, (serde_json::Value, Instant)>>,
}
#[derive(Clone)]
pub(crate) enum Selection {
    Standing(Option<Standing>),
    Message(Funding),
    Unavailable,
}
#[derive(Clone)]
pub(crate) struct Standing {
    controller: Arc<Controller>,
    session: String,
    token: Arc<()>,
}
pub(crate) struct StandingGuard<'a> {
    standing: &'a Standing,
    state: MutexGuard<'a, Fence>,
}
impl StandingGuard<'_> {
    pub fn check(&self) -> Result<()> {
        let state = &self.state;
        if !state.enabled
            || state.unavailable
            || state
                .sessions
                .get(&self.standing.session)
                .is_some_and(|s| s.message)
            || !state
                .standing
                .get(&self.standing.session)
                .and_then(Weak::upgrade)
                .is_some_and(|token| Arc::ptr_eq(&token, &self.standing.token))
        {
            return Err(fail());
        }
        Ok(())
    }
}
impl Standing {
    pub fn guard(&self) -> Result<StandingGuard<'_>> {
        let guard = StandingGuard {
            standing: self,
            state: self.controller.fence.lock().unwrap(),
        };
        guard.check()?;
        Ok(guard)
    }
}
#[derive(Clone)]
pub(crate) struct Funding {
    controller: Arc<Controller>,
    incarnation: Arc<()>,
    binding: InputBinding,
    fence: u64,
    receipt: Uuid,
}
pub(crate) struct Guard<'a> {
    funding: &'a Funding,
    state: MutexGuard<'a, Fence>,
}
impl Guard<'_> {
    pub fn check(&self) -> Result<()> {
        self.funding.check_in(&self.state)
    }
}
impl Funding {
    fn check_in(&self, state: &Fence) -> Result<()> {
        let s = state.sessions.get(&self.binding.session).ok_or_else(fail)?;
        if !state.enabled
            || state.unavailable
            || s.unavailable
            || !Arc::ptr_eq(&s.incarnation, &self.incarnation)
            || s.ambiguous
            || !s.unresolved.is_empty()
            || s.binding.as_ref() != Some(&self.binding)
            || s.fence != self.fence
            || s.active != Some(self.receipt)
        {
            return Err(fail());
        }
        Ok(())
    }
    pub fn guard(&self) -> Result<Guard<'_>> {
        let state = self.controller.fence.lock().map_err(|_| fail())?;
        self.check_in(&state)?;
        Ok(Guard {
            funding: self,
            state,
        })
    }
    pub fn check(&self) -> Result<()> {
        self.guard().map(|_| ())
    }
    pub fn scope(&self) -> Result<allowance::Scope> {
        self.controller.receipt(self.receipt).map(|r| r.scope)
    }
    pub fn id(&self) -> Uuid {
        self.receipt
    }
}
impl Controller {
    pub fn new(state: &Path) -> Arc<Self> {
        let store = Store::new(state);
        let loaded = store.transact(false, |s| Ok(s.sessions.clone()));
        let mut fence = Fence::default();
        match loaded {
            Ok(sessions) => {
                for session in sessions {
                    fence.sessions.insert(
                        session,
                        Session {
                            message: true,
                            ..Session::default()
                        },
                    );
                }
            }
            Err(_) => fence.unavailable = true,
        }
        let (sender, receiver) = tokio::sync::mpsc::channel(256);
        Arc::new(Self {
            runtime: Uuid::new_v4(),
            store,
            journal: Arc::new(allowance::Journal::new(state)),
            fence: Mutex::new(fence),
            sender,
            receiver: Mutex::new(Some(receiver)),
            proposals: Mutex::new(HashMap::new()),
        })
    }
    pub fn start(self: &Arc<Self>, authorized: Arc<dyn Fn(&Receipt) -> bool + Send + Sync>) {
        let Some(mut receiver) = self.receiver.lock().unwrap().take() else {
            return;
        };
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(event) = receiver.recv().await {
                let Some(controller) = weak.upgrade() else {
                    break;
                };
                // No manager or fence lock while persistence runs. Final installation is a CAS.
                let result = controller.accept_durable(&event, authorized.as_ref());
                let mut state = controller.fence.lock().unwrap();
                if let Some(s) = state.sessions.get_mut(&event.delivery.binding.session) {
                    if Arc::ptr_eq(&s.incarnation, &event.incarnation)
                        && s.fence == event.fence
                        && s.binding.as_ref() == Some(&event.delivery.binding)
                        && s.unresolved.is_empty()
                        && !s.unavailable
                    {
                        s.durable = true;
                        match result {
                            Ok(Some(id)) if event.eligible && !s.ambiguous => s.active = Some(id),
                            Ok(_) => {}
                            Err(_) => s.unavailable = true,
                        }
                    }
                }
            }
        });
    }
    fn accept_durable(
        &self,
        event: &Accepted,
        authorized: &dyn Fn(&Receipt) -> bool,
    ) -> Result<Option<Uuid>> {
        let ids = event.receipts.iter().flatten().copied().collect::<Vec<_>>();
        let candidate = self.store.transact(true, |state| {
            let mut last = None;
            for id in &ids {
                if let Some(r) = state.receipts.iter_mut().find(|r| {
                    r.id == *id
                        && r.runtime == self.runtime
                        && r.epoch == event.delivery.binding.epoch
                        && r.scope.session == event.delivery.binding.session
                        && r.status != Status::Accepted
                }) {
                    r.status = event.status;
                    last = Some(r.clone());
                }
            }
            Ok(last)
        })?;
        let Some(receipt) = candidate else {
            return Ok(None);
        };
        if event.status != Status::Accepted
            || !event.eligible
            || receipt.created + 3600 < time::UtcDateTime::now().unix_timestamp()
            || !authorized(&receipt)
        {
            return Ok(None);
        }
        // Serialize default admission with revoke and explicit owner review. Never
        // acquire this fence while holding the receipt store or manager lock.
        let state = self.fence.lock().unwrap();
        let receipt = self.receipt(receipt.id)?;
        if receipt.revoked
            || !state.enabled
            || state.unavailable
            || !state
                .sessions
                .get(&event.delivery.binding.session)
                .is_some_and(|s| {
                    s.message
                        && Arc::ptr_eq(&s.incarnation, &event.incarnation)
                        && s.fence == event.fence
                        && !s.unavailable
                        && !s.ambiguous
                        && s.unresolved.is_empty()
                        && s.binding.as_ref() == Some(&event.delivery.binding)
                })
        {
            return Ok(None);
        }
        if receipt.limit > 0 {
            let current = self.journal.view(&receipt.scope)?;
            self.journal.set_limit(
                &receipt.scope,
                current.revision,
                receipt.limit,
                &receipt.authorization,
                |_| {
                    if authorized(&receipt) {
                        Ok(())
                    } else {
                        Err(fail())
                    }
                },
            )?;
        }
        Ok(Some(receipt.id))
    }
    pub fn set_enabled(&self, enabled: bool) {
        let mut state = self.fence.lock().unwrap();
        state.enabled = enabled;
        if !enabled {
            state.standing.clear();
            for session in state.sessions.values_mut() {
                session.fence += 1;
                session.active = None;
                session.latest = None;
            }
        }
    }
    pub fn capture(self: &Arc<Self>, session: Option<&str>) -> Selection {
        let mut state = self.fence.lock().unwrap();
        if state.unavailable {
            return Selection::Unavailable;
        }
        let Some(session) = session else {
            return Selection::Standing(None);
        };
        if !state.sessions.get(session).is_some_and(|s| s.message) {
            state.standing.retain(|_, token| token.strong_count() > 0);
            let token = if let Some(token) = state.standing.get(session).and_then(Weak::upgrade) {
                token
            } else {
                if state.standing.len() >= 64 {
                    return Selection::Unavailable;
                }
                let token = Arc::new(());
                state
                    .standing
                    .insert(session.into(), Arc::downgrade(&token));
                token
            };
            return Selection::Standing(Some(Standing {
                controller: self.clone(),
                session: session.into(),
                token,
            }));
        }
        let s = &state.sessions[session];
        match (&s.binding, s.active) {
            (Some(binding), Some(receipt))
                if state.enabled && !s.unavailable && !s.ambiguous && s.unresolved.is_empty() =>
            {
                Selection::Message(Funding {
                    controller: self.clone(),
                    incarnation: s.incarnation.clone(),
                    binding: binding.clone(),
                    fence: s.fence,
                    receipt,
                })
            }
            _ => Selection::Unavailable,
        }
    }
    pub fn pending(&self, mut receipt: Receipt, binding: &InputBinding) -> Result<()> {
        if receipt.text.is_empty()
            || receipt.text.len() > 32768
            || receipt.limit > 200
            || receipt.scope.session != binding.session
            || receipt.scope.message != Some(receipt.id)
            || receipt.scope.build.is_some()
        {
            return Err(storage());
        }
        receipt.runtime = self.runtime;
        receipt.epoch = binding.epoch;
        receipt.sha256 = digest(receipt.text.as_bytes());
        receipt.status = Status::Pending;
        receipt.created = time::UtcDateTime::now().unix_timestamp();
        // Set message mode before any submit. Failure remains paused; it cannot restore standing funds.
        {
            let mut state = self.fence.lock().unwrap();
            if state.unavailable
                || (!state.sessions.contains_key(&binding.session) && state.sessions.len() >= 64)
            {
                return Err(storage());
            }
            state.standing.remove(&binding.session);
            let s = state.sessions.entry(binding.session.clone()).or_default();
            s.message = true;
            if s.binding.as_ref() != Some(binding) {
                s.binding = Some(binding.clone());
                s.active = None;
                s.latest = None;
                s.unresolved.clear();
                s.fence += 1;
                s.ambiguous = false;
            }
        }
        self.store
            .transact(true, |state| {
                if !state.sessions.contains(&binding.session) {
                    state.sessions.push(binding.session.clone());
                }
                if state.receipts.iter().any(|r| r.id == receipt.id) {
                    return Err(storage());
                }
                state.receipts.push(receipt);
                Ok(())
            })
            .inspect_err(|_| {
                let mut state = self.fence.lock().unwrap();
                if let Some(s) = state.sessions.get_mut(&binding.session) {
                    s.active = None;
                    s.fence += 1;
                }
            })
    }
    pub fn receipt(&self, id: Uuid) -> Result<Receipt> {
        self.store.transact(false, |state| {
            state
                .receipts
                .iter()
                .find(|r| r.id == id)
                .cloned()
                .ok_or_else(fail)
        })
    }
    pub fn review(self: &Arc<Self>, session: &str, words: &str) -> Result<Funding> {
        let funding = {
            let state = self.fence.lock().unwrap();
            let s = state.sessions.get(session).ok_or_else(fail)?;
            if !state.enabled
                || state.unavailable
                || s.unavailable
                || !s.message
                || !s.durable
                || !s.unresolved.is_empty()
            {
                return Err(fail());
            }
            Funding {
                controller: self.clone(),
                incarnation: s.incarnation.clone(),
                binding: s.binding.clone().ok_or_else(fail)?,
                fence: s.fence,
                receipt: s.latest.ok_or_else(fail)?,
            }
        };
        let r = self.receipt(funding.receipt)?;
        if words.is_empty()
            || words.chars().count() > 200
            || !r.text.contains(words)
            || r.status != Status::Accepted
            || r.runtime != self.runtime
            || r.epoch != funding.binding.epoch
            || r.created + 3600 < time::UtcDateTime::now().unix_timestamp()
        {
            return Err(fail());
        }
        Ok(funding)
    }
    pub fn approve(&self, funding: &Funding, action: impl FnOnce() -> Result<()>) -> Result<()> {
        let mut state = self.fence.lock().unwrap();
        let s = state
            .sessions
            .get(&funding.binding.session)
            .ok_or_else(fail)?;
        if !state.enabled
            || state.unavailable
            || s.unavailable
            || !s.message
            || !s.durable
            || !s.unresolved.is_empty()
            || !Arc::ptr_eq(&s.incarnation, &funding.incarnation)
            || s.fence != funding.fence
            || s.binding.as_ref() != Some(&funding.binding)
            || s.latest != Some(funding.receipt)
        {
            return Err(fail());
        }
        action()?;
        let s = state.sessions.get_mut(&funding.binding.session).unwrap();
        s.ambiguous = false;
        s.active = Some(funding.receipt);
        Ok(())
    }
    pub fn standing(&self, session: &str, action: impl FnOnce() -> Result<()>) -> Result<()> {
        // Fence -> ledger is the sole lock order. A successful reviewed ledger grant
        // precedes durable mode removal, which precedes in-memory reactivation.
        let mut state = self.fence.lock().unwrap();
        action()?;
        self.store.transact(true, |stored| {
            stored.sessions.retain(|s| s != session);
            Ok(())
        })?;
        state.standing.remove(session);
        if let Some(s) = state.sessions.get_mut(session) {
            s.message = false;
            s.latest = None;
            s.durable = false;
            s.active = None;
            s.fence += 1;
        }
        if state
            .sessions
            .get(session)
            .is_some_and(|s| s.unresolved.is_empty())
        {
            state.sessions.remove(session);
        }
        Ok(())
    }
    pub fn revoke(&self, id: Uuid, action: impl FnOnce() -> Result<()>) -> Result<()> {
        let mut state = self.fence.lock().unwrap();
        let receipt = self.store.transact(true, |stored| {
            let receipt = stored
                .receipts
                .iter_mut()
                .find(|r| r.id == id)
                .ok_or_else(fail)?;
            receipt.revoked = true;
            Ok(receipt.clone())
        })?;
        if let Some(s) = state.sessions.get_mut(&receipt.scope.session) {
            if s.active == Some(id)
                || s.latest == Some(id)
                || s.unresolved
                    .values()
                    .flatten()
                    .any(|pending| *pending == Some(id))
            {
                s.fence += 1;
                s.active = None;
            }
        }
        action()
    }
    pub fn state(&self, session: &str) -> serde_json::Value {
        let state = self.fence.lock().unwrap();
        let s = state.sessions.get(session);
        let proposal = s.and_then(|s| s.latest).and_then(|id| {
            self.proposals
                .lock()
                .unwrap()
                .get(&id)
                .filter(|(_, expires)| *expires > Instant::now())
                .map(|(value, _)| value.clone())
        });
        serde_json::json!({"mode":if s.is_some_and(|s|s.message){"message"}else{"standing"},"activeReceipt":s.and_then(|s|s.active),"acceptedReceipt":s.and_then(|s|s.latest),"pendingDeliveries":s.map_or(0,|s|s.unresolved.len()),"paused":state.unavailable||s.is_some_and(|s|s.message&&(s.active.is_none()||s.unavailable||s.ambiguous)),"proposal":proposal})
    }
    pub fn propose(&self, id: Uuid, words: &str, limit: u64) -> Result<()> {
        let mut proposals = self.proposals.lock().unwrap();
        proposals.retain(|_, (_, expiry)| *expiry > Instant::now());
        if !proposals.contains_key(&id) && proposals.len() >= 64 {
            return Err(storage());
        }
        proposals.insert(
            id,
            (
                serde_json::json!({"receiptId":id,"words":words,"limit":limit}),
                Instant::now() + Duration::from_secs(300),
            ),
        );
        Ok(())
    }
}
impl InputObserver for Controller {
    fn begin(&self, delivery: &InputDelivery, receipts: &[Option<Uuid>]) {
        let mut state = self.fence.lock().unwrap();
        if !state.sessions.contains_key(&delivery.binding.session) && state.sessions.len() >= 64 {
            state.unavailable = true;
            return;
        }
        let s = state
            .sessions
            .entry(delivery.binding.session.clone())
            .or_default();
        s.fence += 1;
        s.active = None;
        s.durable = false;
        if s.binding.as_ref() != Some(&delivery.binding) {
            s.binding = Some(delivery.binding.clone());
            s.latest = None;
            s.unresolved.clear();
            s.ambiguous = false;
        }
        if !s.unresolved.is_empty() {
            s.ambiguous = true;
        }
        if s.unresolved.len() >= 64 || receipts.len() > 512 {
            s.unavailable = true;
            return;
        }
        s.unresolved.insert(delivery.id, receipts.to_vec());
    }
    fn accepted(&self, delivery: &InputDelivery) {
        let mut state = self.fence.lock().unwrap();
        let Some(s) = state.sessions.get_mut(&delivery.binding.session) else {
            return;
        };
        s.fence += 1;
        s.active = None;
        s.durable = false;
        s.latest = None;
        let receipts = s.unresolved.remove(&delivery.id).unwrap_or_default();
        let same = s.binding.as_ref() == Some(&delivery.binding);
        if !same || !s.unresolved.is_empty() {
            s.ambiguous = true;
        }
        let eligible = same
            && !s.ambiguous
            && !s.unavailable
            && !receipts.is_empty()
            && receipts.iter().all(Option::is_some);
        if same && s.message && receipts.iter().all(Option::is_some) {
            s.latest = receipts.last().copied().flatten();
        }
        if !receipts.iter().any(Option::is_some) {
            // Ordinary, fully resolved sessions need no retained funding state.
            // Keep pending/uncertain attempts until resolved so opting in cannot
            // overlook a steer that the provider might still consume.
            if !s.message && same && s.unresolved.is_empty() {
                state.sessions.remove(&delivery.binding.session);
            }
            return;
        }
        let event = Accepted {
            incarnation: s.incarnation.clone(),
            delivery: delivery.clone(),
            receipts,
            fence: s.fence,
            eligible,
            status: Status::Accepted,
        };
        if self.sender.try_send(event).is_err() {
            s.unavailable = true;
        }
    }
    fn refused(&self, delivery: &InputDelivery) {
        let mut state = self.fence.lock().unwrap();
        if let Some(s) = state.sessions.get_mut(&delivery.binding.session) {
            s.unresolved.remove(&delivery.id);
        }
        if state
            .sessions
            .get(&delivery.binding.session)
            .is_some_and(|s| !s.message && s.unresolved.is_empty())
        {
            state.sessions.remove(&delivery.binding.session);
        }
    }
    fn uncertain(&self, delivery: &InputDelivery) {
        let mut state = self.fence.lock().unwrap();
        if let Some(s) = state.sessions.get_mut(&delivery.binding.session) {
            s.active = None;
            if let Some(receipts) = s.unresolved.get(&delivery.id) {
                if receipts.iter().any(Option::is_some)
                    && self
                        .sender
                        .try_send(Accepted {
                            incarnation: s.incarnation.clone(),
                            delivery: delivery.clone(),
                            receipts: receipts.clone(),
                            fence: s.fence,
                            eligible: false,
                            status: Status::Uncertain,
                        })
                        .is_err()
                {
                    s.unavailable = true;
                }
            }
        }
    }
    fn invalidate(&self, binding: &InputBinding) {
        let mut state = self.fence.lock().unwrap();
        if let Some(s) = state.sessions.get_mut(&binding.session) {
            s.fence += 1;
            s.active = None;
            s.durable = false;
            s.latest = None;
            if s.binding.as_ref() == Some(binding) {
                s.unresolved.clear();
                s.binding = None;
                s.ambiguous = false;
            } else {
                // A delayed old-process invalidation must not forget steers
                // which the current process might still consume.
                s.ambiguous = true;
            }
        }
        if state
            .sessions
            .get(&binding.session)
            .is_some_and(|s| !s.message && s.unresolved.is_empty())
        {
            state.sessions.remove(&binding.session);
        }
    }
}

#[cfg(test)]
#[path = "gear_zero_input_tests.rs"]
mod tests;
