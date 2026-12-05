//! Finite session purses and paid-request custody, in one atomic native journal.
//! A dispatched request is never replayed, including after an uncertain reply.
use crate::{asset_studio::StudioError, gear_zero_api::digest};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

type Result<T> = std::result::Result<T, StudioError>;
const MAX_PURSES: usize = 64;
const MAX_REQUESTS: usize = 512;
const MAX_BYTES: u64 = 8 * 1024 * 1024;
pub(super) const MAX_ALLOWANCE: u64 = 200;
fn fail(code: &str, message: &str) -> StudioError {
    StudioError::new(code, message)
}
fn invalid() -> StudioError {
    fail("ALLOWANCE_STORAGE", "The generation journal is invalid. No generation was submitted; retained reservations must be inspected.")
}
fn storage() -> StudioError {
    fail("ALLOWANCE_STORAGE", "The generation journal could not be flushed. No new request will be admitted; an already admitted request may still charge.")
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Scope {
    pub server: String,
    pub account: String,
    pub session: String,
    pub root: String,
    // Omission preserves the exact serialized key of existing v1 chat purses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<Build>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic: Option<uuid::Uuid>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Build {
    pub run: uuid::Uuid,
    pub owner: String,
    pub machine: String,
}
impl Scope {
    pub fn key(&self) -> String {
        digest(&serde_json::to_vec(self).unwrap())
    }
    pub(super) fn valid(&self) -> bool {
        [&self.server, &self.account, &self.session]
            .iter()
            .all(|v| !v.is_empty() && v.len() <= 256)
            && !self.root.is_empty()
            && self.root.len() <= 4096
            && self
                .message
                .is_none_or(|id| !id.is_nil() && self.build.is_none() && self.automatic.is_none())
            && self.automatic.is_none_or(|id| !id.is_nil())
            && self.build.as_ref().is_none_or(|build| {
                !build.run.is_nil()
                    && self.session == format!("build:{}", build.run)
                    && [&build.owner, &build.machine]
                        .iter()
                        .all(|value| !value.is_empty() && value.len() <= 256)
            })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Purse {
    pub key: String,
    pub scope: Scope,
    pub revision: u64,
    pub active: bool,
    pub limit: u64,
    pub authorization: String,
    #[serde(default)]
    pub unlimited: bool,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Phase {
    Reserved,
    Dispatched,
    Accepted,
    Refunded,
    CancelledBeforeDispatch,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Request {
    pub purse: String,
    pub request_id: String,
    pub fingerprint: String,
    pub revision: u64,
    pub cost: u64,
    pub policy: u64,
    pub phase: Phase,
    pub prepared_at: String,
    pub job_id: Option<String>,
    pub status: String,
    pub asset_id: Option<String>,
}
pub(super) struct Settlement<'a> {
    pub job: &'a str,
    pub cost: u64,
    pub status: &'a str,
    pub asset: Option<&'a str>,
    pub refunded: bool,
}

/// One Settings decision, bound to this account/environment and current native login.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Automatic {
    pub id: uuid::Uuid,
    pub server: String,
    pub account: String,
    pub authorization: String,
    pub revision: u64,
    pub enabled: bool,
}
impl Automatic {
    fn matches(&self, scope: &Scope) -> bool {
        scope.automatic == Some(self.id)
            && scope.server == self.server
            && scope.account == self.account
    }
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct State {
    version: u32,
    purses: Vec<Purse>,
    requests: Vec<Request>,
    #[serde(default)]
    automatic: Vec<Automatic>,
}

pub(super) fn request_id(value: &str) -> bool {
    (16..=80).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
pub(super) fn resource_id(value: &str, prefix: &str) -> bool {
    value.len() > prefix.len()
        && value.len() <= 128
        && value.starts_with(prefix)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl State {
    fn check_automatic(&self, scope: &Scope, snapshot: Option<&Automatic>) -> Result<()> {
        match (scope.automatic, snapshot) {
            (None, None) => Ok(()),
            (Some(_), Some(snapshot))
                if snapshot.matches(scope)
                    && self.automatic.iter().any(|p| {
                        p.id == snapshot.id
                            && p.enabled
                            && p.revision == snapshot.revision
                            && p.authorization == snapshot.authorization
                    }) =>
            {
                Ok(())
            }
            _ => Err(fail(
                "AUTOMATIC_CHANGED",
                "Automatic spending changed. This invocation cannot use a newer Settings decision.",
            )),
        }
    }
    fn validate(&self) -> Result<()> {
        if self.version != 1 || self.purses.len() > MAX_PURSES || self.requests.len() > MAX_REQUESTS
        {
            return Err(invalid());
        }
        if self.automatic.len() > 16 {
            return Err(invalid());
        }
        for (index, policy) in self.automatic.iter().enumerate() {
            if policy.id.is_nil()
                || policy.server.is_empty()
                || policy.server.len() > 256
                || policy.account.is_empty()
                || policy.account.len() > 256
                || !hash(&policy.authorization)
                || policy.revision == 0
                || self.automatic[..index].iter().any(|p| {
                    p.id == policy.id || (p.server == policy.server && p.account == policy.account)
                })
            {
                return Err(invalid());
            }
        }
        for (index, purse) in self.purses.iter().enumerate() {
            if !purse.scope.valid()
                || purse.key != purse.scope.key()
                || purse.limit > MAX_ALLOWANCE
                || purse.unlimited != purse.scope.automatic.is_some()
                || (purse.unlimited
                    && (purse.limit != 0
                        || !self.automatic.iter().any(|p| p.matches(&purse.scope))))
                || !hash(&purse.authorization)
                || self.purses[..index].iter().any(|p| p.key == purse.key)
            {
                return Err(invalid());
            }
        }
        for (index, request) in self.requests.iter().enumerate() {
            let purse = self
                .purses
                .iter()
                .find(|p| p.key == request.purse)
                .ok_or_else(invalid)?;
            if !request_id(&request.request_id)
                || !hash(&request.fingerprint)
                || request.cost
                    > if purse.unlimited {
                        9_007_199_254_740_991
                    } else {
                        MAX_ALLOWANCE
                    }
                || request.policy > 9_007_199_254_740_991
                || request.revision > purse.revision
                || request.prepared_at.is_empty()
                || request.prepared_at.len() > 64
                || request.status.len() > 64
                || request
                    .asset_id
                    .as_ref()
                    .is_some_and(|id| !resource_id(id, "genasset_"))
                || request
                    .job_id
                    .as_ref()
                    .is_some_and(|id| !resource_id(id, "genjob_"))
                || (matches!(request.phase, Phase::Accepted | Phase::Refunded)
                    != request.job_id.is_some())
                || self.requests[..index].iter().any(|old| {
                    let prior = self.purses.iter().find(|p| p.key == old.purse).unwrap();
                    prior.scope.server == purse.scope.server
                        && prior.scope.account == purse.scope.account
                        && (old.request_id == request.request_id
                            || (request.job_id.is_some() && old.job_id == request.job_id))
                })
            {
                return Err(invalid());
            }
        }
        Ok(())
    }
    fn usage(&self, key: &str) -> (u64, u64) {
        let mut spent = 0;
        let mut held = 0;
        for request in self.requests.iter().filter(|r| r.purse == key) {
            match request.phase {
                Phase::Accepted => spent += request.cost,
                Phase::Reserved | Phase::Dispatched => held += request.cost,
                Phase::Refunded | Phase::CancelledBeforeDispatch => {}
            }
        }
        (spent, held)
    }
    fn view(&self, scope: &Scope) -> View {
        let key = scope.key();
        let purse = self.purses.iter().find(|p| p.key == key);
        let (spent, held) = self.usage(&key);
        let active = purse.is_some_and(|p| p.active);
        let limit = purse.map_or(0, |p| p.limit);
        View {
            authorization: purse.map(|p| p.authorization.clone()),
            revision: purse.map_or(0, |p| p.revision),
            active,
            limit,
            spent,
            held,
            unlimited: purse.is_some_and(|p| p.unlimited),
            remaining: if active {
                limit.saturating_sub(spent + held)
            } else {
                0
            },
            requests: self
                .requests
                .iter()
                .filter(|r| r.purse == key)
                .cloned()
                .collect(),
            capacity: self.requests.len() < MAX_REQUESTS
                && (purse.is_some() || self.purses.len() < MAX_PURSES),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct View {
    #[serde(skip)]
    pub authorization: Option<String>,
    pub revision: u64,
    pub active: bool,
    pub limit: u64,
    pub spent: u64,
    pub held: u64,
    pub remaining: u64,
    pub unlimited: bool,
    pub capacity: bool,
    pub requests: Vec<Request>,
}

// Explicit unlock is required: a concurrently forked process can briefly inherit the
// open file description, so closing our descriptor alone need not release its flock.
struct JournalFileLock(File);
impl Drop for JournalFileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub(super) struct Journal {
    directory: PathBuf,
    gate: Mutex<()>,
}
impl Journal {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            directory: state_dir.join("gear-zero-generation"),
            gate: Mutex::new(()),
        }
    }
    fn transact<T>(&self, write: bool, action: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        let _gate = self.gate.lock().map_err(|_| invalid())?;
        let builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        match builder.create(&self.directory) {
            Ok(()) => {
                #[cfg(unix)]
                File::open(self.directory.parent().ok_or_else(storage)?)
                    .and_then(|f| f.sync_all())
                    .map_err(|_| storage())?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(storage()),
        }
        if !std::fs::symlink_metadata(&self.directory)
            .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
        {
            return Err(invalid());
        }
        let lock_path = self.directory.join("journal.lock");
        if std::fs::symlink_metadata(&lock_path)
            .is_ok_and(|m| !m.is_file() || m.file_type().is_symlink())
        {
            return Err(invalid());
        }
        let mut options = File::options();
        options.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options.open(&lock_path).map_err(|_| storage())?;
        lock.try_lock().map_err(|_| {
            fail(
                "BUSY",
                "Another process is updating generation allowances. Please retry.",
            )
        })?;
        let _lock = JournalFileLock(lock);
        let path = self.directory.join("journal.json");
        let marker = self.directory.join("initialized");
        let mut state = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if !metadata.is_file()
                    || metadata.file_type().is_symlink()
                    || metadata.len() > MAX_BYTES
                {
                    return Err(invalid());
                }
                let file = File::open(&path).map_err(|_| invalid())?;
                let mut bytes = Vec::new();
                file.take(MAX_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| invalid())?;
                if bytes.len() as u64 > MAX_BYTES {
                    return Err(invalid());
                }
                serde_json::from_slice::<State>(&bytes).map_err(|_| invalid())?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::symlink_metadata(&marker) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => State {
                        version: 1,
                        ..State::default()
                    },
                    _ => return Err(invalid()),
                }
            }
            Err(_) => return Err(invalid()),
        };
        state.validate()?;
        let result = action(&mut state)?;
        if write {
            state.validate()?;
            let bytes = serde_json::to_vec(&state).map_err(|_| storage())?;
            if bytes.len() as u64 > MAX_BYTES {
                return Err(storage());
            }
            let mut marker_options = File::options();
            marker_options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                marker_options.mode(0o600);
            }
            match marker_options.open(&marker) {
                Ok(file) => {
                    file.sync_all().map_err(|_| storage())?;
                    #[cfg(unix)]
                    File::open(&self.directory)
                        .and_then(|f| f.sync_all())
                        .map_err(|_| storage())?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !std::fs::symlink_metadata(&marker)
                        .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
                    {
                        return Err(invalid());
                    }
                }
                Err(_) => return Err(storage()),
            }
            let mut temporary =
                tempfile::NamedTempFile::new_in(&self.directory).map_err(|_| storage())?;
            temporary
                .write_all(&bytes)
                .and_then(|()| temporary.as_file().sync_all())
                .map_err(|_| storage())?;
            temporary.persist(&path).map_err(|_| storage())?;
            #[cfg(unix)]
            File::open(&self.directory)
                .and_then(|f| f.sync_all())
                .map_err(|_| storage())?;
        }
        Ok(result)
    }
    pub fn view(&self, scope: &Scope) -> Result<View> {
        if !scope.valid() {
            return Err(invalid());
        }
        self.transact(false, |state| Ok(state.view(scope)))
    }
    pub fn original_scope(&self, scope: &Scope, id: &str) -> Result<Scope> {
        self.transact(false, |state| {
            state
                .requests
                .iter()
                .find_map(|r| {
                    if r.request_id != id {
                        return None;
                    }
                    let original = &state.purses.iter().find(|p| p.key == r.purse)?.scope;
                    (original.server == scope.server
                        && original.account == scope.account
                        && original.session == scope.session
                        && original.root == scope.root
                        && original.build == scope.build)
                        .then(|| original.clone())
                })
                .ok_or_else(|| {
                    fail(
                        "REQUEST_NOT_FOUND",
                        "The original request is not in this account and native scope.",
                    )
                })
        })
    }
    pub fn history(&self, scope: &Scope, offset: usize) -> Result<(Vec<serde_json::Value>, usize)> {
        self.transact(false, |state| {
            let all = state
                .requests
                .iter()
                .filter_map(|request| {
                    let purse = state.purses.iter().find(|p| p.key == request.purse)?;
                    let original = &purse.scope;
                    if original.server != scope.server
                        || original.account != scope.account
                        || original.session != scope.session
                        || original.root != scope.root
                        || original.build != scope.build
                    {
                        return None;
                    }
                    Some((request, original))
                })
                .collect::<Vec<_>>();
            let total = all.len();
            let mut page = all
                .into_iter()
                .rev()
                .skip(offset)
                .take(8)
                .filter_map(|(request, original)| {
                    let mut value = serde_json::to_value(request).ok()?;
                    value["funding"] = if let Some(id) = original.automatic {
                        serde_json::json!({"automaticId":id})
                    } else if let Some(id) = original.message {
                        serde_json::json!({"messageId":id})
                    } else {
                        serde_json::json!({"originalFinite":true})
                    };
                    Some(value)
                })
                .collect::<Vec<_>>();
            page.reverse();
            Ok((page, total))
        })
    }
    pub fn automatic(&self) -> Result<Vec<Automatic>> {
        self.transact(false, |state| Ok(state.automatic.clone()))
    }
    pub fn set_automatic(
        &self,
        server: &str,
        account: &str,
        authorization: &str,
        revision: u64,
        enabled: bool,
    ) -> Result<Automatic> {
        if server.is_empty()
            || server.len() > 256
            || account.is_empty()
            || account.len() > 256
            || !hash(authorization)
        {
            return Err(invalid());
        }
        self.transact(true, |state| {
            let index = state
                .automatic
                .iter()
                .position(|p| p.server == server && p.account == account);
            if index.map_or(0, |i| state.automatic[i].revision) != revision {
                return Err(fail(
                    "AUTOMATIC_CHANGED",
                    "Automatic spending changed. Review Settings again.",
                ));
            }
            let next = revision.checked_add(1).ok_or_else(invalid)?;
            let policy = Automatic {
                id: index.map_or_else(uuid::Uuid::new_v4, |i| state.automatic[i].id),
                server: server.into(),
                account: account.into(),
                authorization: authorization.into(),
                revision: next,
                enabled,
            };
            if let Some(i) = index {
                state.automatic[i] = policy.clone();
            } else {
                if state.automatic.len() >= 16 {
                    return Err(fail(
                        "ALLOWANCE_FULL",
                        "Automatic spending account storage is full.",
                    ));
                }
                state.automatic.push(policy.clone());
            }
            Ok(policy)
        })
    }
    pub fn ensure_automatic(&self, scope: &Scope, snapshot: &Automatic) -> Result<View> {
        if !scope.valid() {
            return Err(invalid());
        }
        self.transact(true, |state| {
            state.check_automatic(scope, Some(snapshot))?;
            let key = scope.key();
            if let Some(purse) = state.purses.iter_mut().find(|p| p.key == key) {
                if !purse.active || purse.authorization != snapshot.authorization {
                    purse.revision = purse.revision.checked_add(1).ok_or_else(invalid)?;
                    purse.authorization = snapshot.authorization.clone();
                    purse.active = true;
                }
            } else {
                if state.purses.len() >= MAX_PURSES {
                    return Err(fail(
                        "ALLOWANCE_FULL",
                        "Generation allowance storage is full.",
                    ));
                }
                state.purses.push(Purse {
                    key,
                    scope: scope.clone(),
                    revision: 1,
                    active: true,
                    limit: 0,
                    authorization: snapshot.authorization.clone(),
                    unlimited: true,
                });
            }
            Ok(state.view(scope))
        })
    }
    pub fn set_limit(
        &self,
        scope: &Scope,
        revision: u64,
        limit: u64,
        authorization: &str,
        check: impl FnOnce(&View) -> Result<()>,
    ) -> Result<View> {
        if !scope.valid()
            || scope.automatic.is_some()
            || limit > MAX_ALLOWANCE
            || !hash(authorization)
        {
            return Err(fail(
                "INVALID_PARAMS",
                "The chat allowance must be between 0 and 200 coins.",
            ));
        }
        self.transact(true, |state| {
            if state.view(scope).revision != revision { return Err(fail("ALLOWANCE_CHANGED", "The allowance changed. Review it again.")); }
            check(&state.view(scope))?;
            let key = scope.key();
            let next = revision.checked_add(1).ok_or_else(invalid)?;
            if let Some(purse) = state.purses.iter_mut().find(|p| p.key == key) {
                purse.revision = next;
                purse.limit = limit;
                purse.active = true;
                purse.authorization = authorization.to_owned();
            }
            else {
                if state.purses.len() >= MAX_PURSES { return Err(fail("ALLOWANCE_FULL", "Generation allowance storage is full. Existing requests can still be reconciled or revoked.")); }
                state.purses.push(Purse { key, scope: scope.clone(), revision: next, active: true, limit, authorization: authorization.to_owned(), unlimited: false });
            }
            Ok(state.view(scope))
        })
    }
    pub fn revoke(&self, scope: &Scope) -> Result<View> {
        if !scope.valid() {
            return Err(invalid());
        }
        self.transact(true, |state| {
            if let Some(purse) = state.purses.iter_mut().find(|p| p.key == scope.key()) {
                purse.active = false;
                purse.revision = purse.revision.checked_add(1).ok_or_else(invalid)?;
            }
            Ok(state.view(scope))
        })
    }
    pub fn prior(&self, scope: &Scope, id: &str, fingerprint: &str) -> Result<Option<Request>> {
        self.transact(false, |state| {
            Self::find_prior(state, scope, id, fingerprint)
        })
    }
    fn find_prior(
        state: &State,
        scope: &Scope,
        id: &str,
        fingerprint: &str,
    ) -> Result<Option<Request>> {
        for request in &state.requests {
            let purse = state
                .purses
                .iter()
                .find(|p| p.key == request.purse)
                .unwrap();
            if purse.scope.server == scope.server
                && purse.scope.account == scope.account
                && request.request_id == id
            {
                if request.purse != scope.key() || request.fingerprint != fingerprint {
                    return Err(fail("REQUEST_REUSED", "That request ID already belongs to different work. No generation was submitted."));
                }
                return Ok(Some(request.clone()));
            }
        }
        Ok(None)
    }
    #[cfg(all(test, any(target_os = "macos", windows)))]
    pub fn reserve(&self, scope: &Scope, request: Request, wallet_balance: u64) -> Result<Request> {
        self.reserve_automatic(scope, request, wallet_balance, None)
    }
    pub fn reserve_automatic(
        &self,
        scope: &Scope,
        mut request: Request,
        wallet_balance: u64,
        automatic: Option<&Automatic>,
    ) -> Result<Request> {
        self.transact(true, |state| {
            state.check_automatic(scope, automatic)?;
            if Self::find_prior(state, scope, &request.request_id, &request.fingerprint)?.is_some() { return Err(fail("REQUEST_REUSED", "This request already has a retained result or reservation. It will not be submitted again.")); }
            let view = state.view(scope);
            if !view.active || view.revision != request.revision { return Err(fail("ALLOWANCE_CHANGED", "The generation allowance is disabled or changed. Nothing was submitted.")); }
            if !view.unlimited && request.cost > view.remaining { return Err(fail("ALLOWANCE_REQUIRED", "This budget's remaining allowance does not cover the generation.")); }
            let account_holds: u64 = state.requests.iter().filter(|r| matches!(r.phase, Phase::Reserved | Phase::Dispatched) && state.purses.iter().find(|p| p.key == r.purse).is_some_and(|p| p.scope.server == scope.server && p.scope.account == scope.account)).map(|r| r.cost).sum();
            if account_holds + request.cost > wallet_balance { return Err(fail("GENERATION_BALANCE_HELD", "The server balance after this account's unresolved generation holds does not cover the request. Read existing requests before starting different work.")); }
            if state.requests.len() >= MAX_REQUESTS { return Err(fail("ALLOWANCE_FULL", "Generation request storage is full. Existing requests can still be reconciled or revoked.")); }
            request.purse = scope.key(); request.phase = Phase::Reserved; request.job_id = None; request.asset_id = None;
            state.requests.push(request.clone());
            Ok(request)
        })
    }
    /// The closure must synchronously verify current native authority. No provider IO here.
    #[cfg(all(test, any(target_os = "macos", windows)))]
    pub fn dispatch(
        &self,
        scope: &Scope,
        id: &str,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.dispatch_automatic(scope, id, None, check)
    }
    pub fn dispatch_automatic(
        &self,
        scope: &Scope,
        id: &str,
        automatic: Option<&Automatic>,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.transact(true, |state| {
            state.check_automatic(scope, automatic)?;
            let purse = state
                .purses
                .iter()
                .find(|p| p.key == scope.key())
                .ok_or_else(invalid)?;
            let request = state
                .requests
                .iter_mut()
                .find(|r| r.purse == purse.key && r.request_id == id)
                .ok_or_else(invalid)?;
            if !purse.active
                || purse.revision != request.revision
                || request.phase != Phase::Reserved
            {
                return Err(fail(
                    "ALLOWANCE_CHANGED",
                    "The request was revoked or already admitted. It will not be submitted again.",
                ));
            }
            check()?;
            request.phase = Phase::Dispatched;
            request.status = "uncertain".into();
            Ok(())
        })
    }
    pub fn cancel_before_dispatch(&self, scope: &Scope, id: &str) -> Result<()> {
        self.transact(true, |state| {
            let request = state
                .requests
                .iter_mut()
                .find(|r| r.purse == scope.key() && r.request_id == id)
                .ok_or_else(invalid)?;
            if request.phase != Phase::Reserved {
                return Err(invalid());
            }
            request.phase = Phase::CancelledBeforeDispatch;
            request.status = "not submitted".into();
            Ok(())
        })
    }
    pub fn settle(&self, scope: &Scope, id: &str, settlement: Settlement<'_>) -> Result<Request> {
        let Settlement {
            job,
            cost,
            status,
            asset,
            refunded,
        } = settlement;
        if !resource_id(job, "genjob_")
            || status.is_empty()
            || status.len() > 64
            || asset.is_some_and(|s| !resource_id(s, "genasset_"))
        {
            return Err(fail(
                "SERVER_RESPONSE",
                "The job response is invalid. The reservation remains held.",
            ));
        }
        self.transact(true, |state| {
            let index = state.requests.iter().position(|r| r.purse == scope.key() && r.request_id == id).ok_or_else(invalid)?;
            if state.requests.iter().enumerate().any(|(i, r)| i != index && r.job_id.as_deref() == Some(job) && state.purses.iter().find(|p| p.key == r.purse).is_some_and(|p| p.scope.server == scope.server && p.scope.account == scope.account)) { return Err(fail("SERVER_RESPONSE", "The server returned a job already assigned to another request. The reservation remains held.")); }
            let request = &mut state.requests[index];
            if request.cost != cost || !matches!(request.phase, Phase::Dispatched | Phase::Accepted | Phase::Refunded)
                || request.job_id.as_deref().is_some_and(|old| old != job) { return Err(fail("SERVER_RESPONSE", "The job or charge does not match this request. The reservation remains held.")); }
            // A refund requires a previously retained accepted receipt, never just a submit reply.
            if refunded && request.phase == Phase::Dispatched { return Err(fail("SERVER_RESPONSE", "A refund cannot be credited before the accepted job was retained.")); }
            request.job_id = Some(job.into()); request.status = status.into(); request.asset_id = asset.map(str::to_owned);
            if refunded || request.phase == Phase::Refunded { request.phase = Phase::Refunded; } else { request.phase = Phase::Accepted; }
            Ok(request.clone())
        })
    }
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    use super::*;
    mod automatic_tests {
        include!("gear_zero_auto_journal_tests.rs");
    }
    fn scope() -> Scope {
        Scope {
            build: None,
            message: None,
            automatic: None,
            server: "https://gearzero.ai".into(),
            account: "one".into(),
            session: "session-one".into(),
            root: "/game".into(),
        }
    }
    fn request(n: usize, cost: u64, revision: u64) -> Request {
        Request {
            purse: String::new(),
            request_id: format!("request_number_{n:06}"),
            fingerprint: digest(format!("prompt-{n}").as_bytes()),
            revision,
            cost,
            policy: 1,
            phase: Phase::Reserved,
            prepared_at: "2026-11-08T00:00:00Z".into(),
            job_id: None,
            status: "reserved".into(),
            asset_id: None,
        }
    }
    fn accepted(journal: &Journal, s: &Scope, n: usize, cost: u64, revision: u64) -> Request {
        let request = journal
            .reserve(s, request(n, cost, revision), 9007199254740991)
            .unwrap();
        journal.dispatch(s, &request.request_id, || Ok(())).unwrap();
        journal
            .settle(
                s,
                &request.request_id,
                Settlement {
                    job: &format!("genjob_{n}"),
                    cost,
                    status: "queued",
                    asset: None,
                    refunded: false,
                },
            )
            .unwrap()
    }
    #[test]
    fn legacy_chat_keys_and_uncertain_holds_survive_new_build_scope_support() {
        let root = tempfile::tempdir().unwrap();
        let legacy = r#"{"server":"https://gearzero.ai","account":"one","session":"session-one","root":"/game"}"#;
        let chat: Scope = serde_json::from_str(legacy).unwrap();
        assert_eq!(serde_json::to_string(&chat).unwrap(), legacy);
        assert_eq!(chat.key(), digest(legacy.as_bytes()));
        let journal = Journal::new(root.path());
        journal
            .set_limit(&chat, 0, 50, &digest(b"credential"), |_| Ok(()))
            .unwrap();
        journal.reserve(&chat, request(1, 10, 1), 100).unwrap();
        journal
            .dispatch(&chat, &request(1, 10, 1).request_id, || Ok(()))
            .unwrap();
        let identity = Build {
            run: uuid::Uuid::new_v4(),
            owner: "owner".into(),
            machine: "machine".into(),
        };
        let mut build = chat.clone();
        build.session = format!("build:{}", identity.run);
        build.build = Some(identity);
        assert_ne!(chat.key(), build.key());
        assert_eq!(journal.view(&build).unwrap().remaining, 0);
        journal
            .set_limit(&build, 0, 20, &digest(b"credential"), |_| Ok(()))
            .unwrap();
        accepted(&journal, &build, 2, 10, 1);
        drop(journal);
        let journal = Journal::new(root.path());
        assert_eq!(journal.view(&chat).unwrap().held, 10);
        assert_eq!(journal.view(&chat).unwrap().remaining, 40);
        assert_eq!(journal.view(&build).unwrap().spent, 10);
        assert_eq!(journal.view(&build).unwrap().remaining, 10);
        let mut other = build.clone();
        other.build.as_mut().unwrap().run = uuid::Uuid::new_v4();
        other.session = format!("build:{}", other.build.as_ref().unwrap().run);
        assert_eq!(journal.view(&other).unwrap().remaining, 0);
        // A tagged scope cannot masquerade as the legacy key/session or omit its owner.
        other.session = chat.session;
        assert!(!other.valid());
        other = build;
        other.build.as_mut().unwrap().owner.clear();
        assert!(!other.valid());
    }
    #[test]
    fn reservations_and_accepted_jobs_survive_reopen_without_replay() {
        let root = tempfile::tempdir().unwrap();
        let s = scope();
        let journal = Journal::new(root.path());
        journal
            .set_limit(&s, 0, 20, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        let a = accepted(&journal, &s, 1, 8, 1);
        let b = journal
            .reserve(&s, request(2, 7, 1), 9007199254740991)
            .unwrap();
        journal.dispatch(&s, &b.request_id, || Ok(())).unwrap();
        drop(journal);
        let journal = Journal::new(root.path());
        let view = journal.view(&s).unwrap();
        assert_eq!((view.spent, view.held, view.remaining), (8, 7, 5));
        assert_eq!(
            journal
                .prior(&s, &a.request_id, &a.fingerprint)
                .unwrap()
                .unwrap()
                .job_id,
            a.job_id
        );
        assert_eq!(
            journal
                .prior(&s, &b.request_id, &b.fingerprint)
                .unwrap()
                .unwrap()
                .phase,
            Phase::Dispatched
        );
        assert_eq!(
            journal
                .reserve(&s, request(1, 8, 1), 9007199254740991)
                .unwrap_err()
                .code,
            "REQUEST_REUSED"
        );
        assert!(journal
            .dispatch(&s, &b.request_id, || panic!("no repeated dispatch"))
            .is_err());
    }
    #[test]
    fn request_ids_are_account_global_and_cannot_move_between_chats_or_prompts() {
        let root = tempfile::tempdir().unwrap();
        let journal = Journal::new(root.path());
        let s = scope();
        journal
            .set_limit(&s, 0, 20, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        let first = accepted(&journal, &s, 1, 5, 1);
        let mut other = s.clone();
        other.session = "another".into();
        journal
            .set_limit(&other, 0, 20, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        assert_eq!(
            journal
                .reserve(&other, request(1, 5, 1), 9007199254740991)
                .unwrap_err()
                .code,
            "REQUEST_REUSED"
        );
        assert_eq!(
            journal
                .prior(&s, &first.request_id, &digest(b"other prompt"))
                .unwrap_err()
                .code,
            "REQUEST_REUSED"
        );
        other.account = "two".into();
        journal
            .set_limit(&other, 0, 20, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        accepted(&journal, &other, 1, 5, 1);
    }
    #[test]
    fn lowering_revoking_and_regranting_never_resets_prior_usage() {
        let root = tempfile::tempdir().unwrap();
        let journal = Journal::new(root.path());
        let s = scope();
        journal
            .set_limit(&s, 0, 50, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        accepted(&journal, &s, 1, 20, 1);
        let pending = journal
            .reserve(&s, request(2, 10, 1), 9007199254740991)
            .unwrap();
        let view = journal
            .set_limit(&s, 1, 5, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        assert_eq!((view.spent, view.held, view.remaining), (20, 10, 0));
        assert!(journal
            .dispatch(&s, &pending.request_id, || panic!("stale revision"))
            .is_err());
        let revoked = journal.revoke(&s).unwrap();
        assert!(!revoked.active);
        assert_eq!(revoked.revision, 3);
        let view = journal
            .set_limit(&s, 3, 50, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        assert_eq!((view.spent, view.held, view.remaining), (20, 10, 20));
        journal
            .cancel_before_dispatch(&s, &pending.request_id)
            .unwrap();
        assert_eq!(journal.view(&s).unwrap().remaining, 30);
        assert!(journal
            .reserve(&s, request(3, 31, 4), 9007199254740991)
            .is_err());
    }
    #[test]
    fn revocation_and_native_check_failure_prevent_admission() {
        let root = tempfile::tempdir().unwrap();
        let journal = Journal::new(root.path());
        let s = scope();
        journal
            .set_limit(&s, 0, 20, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        let pending = journal
            .reserve(&s, request(1, 10, 1), 9007199254740991)
            .unwrap();
        assert_eq!(
            journal
                .dispatch(&s, &pending.request_id, || Err(fail(
                    "SCOPE_CHANGED",
                    "changed"
                )))
                .unwrap_err()
                .code,
            "SCOPE_CHANGED"
        );
        assert_eq!(journal.view(&s).unwrap().requests[0].phase, Phase::Reserved);
        journal.revoke(&s).unwrap();
        assert!(journal
            .dispatch(&s, &pending.request_id, || panic!("revoked"))
            .is_err());
        journal
            .cancel_before_dispatch(&s, &pending.request_id)
            .unwrap();
        assert_eq!(journal.view(&s).unwrap().held, 0);
    }
    #[test]
    fn revoking_admitted_work_does_not_release_or_refund_it() {
        let root = tempfile::tempdir().unwrap();
        let journal = Journal::new(root.path());
        let s = scope();
        journal
            .set_limit(&s, 0, 20, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        let pending = journal
            .reserve(&s, request(1, 10, 1), 9007199254740991)
            .unwrap();
        journal
            .dispatch(&s, &pending.request_id, || Ok(()))
            .unwrap();
        journal.revoke(&s).unwrap();
        assert!(journal
            .cancel_before_dispatch(&s, &pending.request_id)
            .is_err());
        assert_eq!(journal.view(&s).unwrap().held, 10);
        journal
            .settle(
                &s,
                &pending.request_id,
                Settlement {
                    job: "genjob_one",
                    cost: 10,
                    status: "queued",
                    asset: None,
                    refunded: false,
                },
            )
            .unwrap();
        assert_eq!(
            (
                journal.view(&s).unwrap().spent,
                journal.view(&s).unwrap().held
            ),
            (10, 0)
        );
    }
    #[test]
    fn only_matching_retained_paid_job_refunds_once() {
        let root = tempfile::tempdir().unwrap();
        let journal = Journal::new(root.path());
        let s = scope();
        journal
            .set_limit(&s, 0, 20, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        let pending = journal
            .reserve(&s, request(1, 10, 1), 9007199254740991)
            .unwrap();
        journal
            .dispatch(&s, &pending.request_id, || Ok(()))
            .unwrap();
        assert!(journal
            .settle(
                &s,
                &pending.request_id,
                Settlement {
                    job: "genjob_one",
                    cost: 10,
                    status: "failed",
                    asset: None,
                    refunded: true
                }
            )
            .is_err());
        assert!(journal
            .settle(
                &s,
                &pending.request_id,
                Settlement {
                    job: "genjob_one",
                    cost: 11,
                    status: "queued",
                    asset: None,
                    refunded: false
                }
            )
            .is_err());
        assert_eq!(journal.view(&s).unwrap().held, 10);
        journal
            .settle(
                &s,
                &pending.request_id,
                Settlement {
                    job: "genjob_one",
                    cost: 10,
                    status: "queued",
                    asset: None,
                    refunded: false,
                },
            )
            .unwrap();
        assert!(journal
            .settle(
                &s,
                &pending.request_id,
                Settlement {
                    job: "genjob_other",
                    cost: 10,
                    status: "failed",
                    asset: None,
                    refunded: true
                }
            )
            .is_err());
        journal
            .settle(
                &s,
                &pending.request_id,
                Settlement {
                    job: "genjob_one",
                    cost: 10,
                    status: "failed",
                    asset: None,
                    refunded: true,
                },
            )
            .unwrap();
        assert_eq!(journal.view(&s).unwrap().remaining, 20);
        journal
            .settle(
                &s,
                &pending.request_id,
                Settlement {
                    job: "genjob_one",
                    cost: 10,
                    status: "failed",
                    asset: None,
                    refunded: true,
                },
            )
            .unwrap();
        journal
            .settle(
                &s,
                &pending.request_id,
                Settlement {
                    job: "genjob_one",
                    cost: 10,
                    status: "queued",
                    asset: None,
                    refunded: false,
                },
            )
            .unwrap();
        assert_eq!(
            (
                journal.view(&s).unwrap().spent,
                journal.view(&s).unwrap().held
            ),
            (0, 0)
        );
    }
    #[test]
    fn one_server_job_cannot_settle_two_different_requests() {
        let root = tempfile::tempdir().unwrap();
        let journal = Journal::new(root.path());
        let s = scope();
        journal
            .set_limit(&s, 0, 20, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        accepted(&journal, &s, 1, 5, 1);
        let pending = journal
            .reserve(&s, request(2, 5, 1), 9007199254740991)
            .unwrap();
        journal
            .dispatch(&s, &pending.request_id, || Ok(()))
            .unwrap();
        assert!(journal
            .settle(
                &s,
                &pending.request_id,
                Settlement {
                    job: "genjob_1",
                    cost: 5,
                    status: "queued",
                    asset: None,
                    refunded: false
                }
            )
            .is_err());
        assert_eq!(journal.view(&s).unwrap().held, 5);
    }
    #[test]
    fn missing_corrupt_and_unknown_journals_never_reset_allowance() {
        for damage in ["missing", "truncated", "version", "unknown"] {
            let root = tempfile::tempdir().unwrap();
            let journal = Journal::new(root.path());
            let s = scope();
            journal
                .set_limit(&s, 0, 20, &digest(b"test credential"), |_| Ok(()))
                .unwrap();
            accepted(&journal, &s, 1, 10, 1);
            let path = root.path().join("gear-zero-generation/journal.json");
            match damage {
                "missing" => std::fs::remove_file(&path).unwrap(),
                "truncated" => std::fs::write(&path, b"{").unwrap(),
                _ => {
                    let mut value: serde_json::Value =
                        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                    if damage == "version" {
                        value["version"] = 2.into();
                    } else {
                        value["ignored"] = true.into();
                    }
                    std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
                }
            }
            assert_eq!(
                journal.view(&s).unwrap_err().code,
                "ALLOWANCE_STORAGE",
                "{damage}"
            );
            assert!(
                journal
                    .set_limit(&s, 0, 200, &digest(b"test credential"), |_| Ok(()))
                    .is_err(),
                "{damage}"
            );
        }
    }
    #[test]
    fn capacity_refuses_free_requests_but_preserves_reconciliation_and_revoke() {
        let root = tempfile::tempdir().unwrap();
        let journal = Journal::new(root.path());
        let s = scope();
        journal
            .set_limit(&s, 0, 0, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        for n in 0..MAX_REQUESTS {
            journal
                .reserve(&s, request(n, 0, 1), 9007199254740991)
                .unwrap();
        }
        assert_eq!(
            journal
                .reserve(&s, request(MAX_REQUESTS, 0, 1), 9007199254740991)
                .unwrap_err()
                .code,
            "ALLOWANCE_FULL"
        );
        let first = request(0, 0, 1);
        journal.dispatch(&s, &first.request_id, || Ok(())).unwrap();
        journal
            .settle(
                &s,
                &first.request_id,
                Settlement {
                    job: "genjob_first",
                    cost: 0,
                    status: "queued",
                    asset: None,
                    refunded: false,
                },
            )
            .unwrap();
        assert!(!journal.view(&s).unwrap().capacity);
        journal.revoke(&s).unwrap();
        assert!(!journal.view(&s).unwrap().active);
    }
    #[test]
    fn independently_opened_journals_cannot_overspend_concurrently() {
        let root = tempfile::tempdir().unwrap();
        let s = scope();
        Journal::new(root.path())
            .set_limit(&s, 0, 50, &digest(b"test credential"), |_| Ok(()))
            .unwrap();
        let threads: Vec<_> = (0..12)
            .map(|n| {
                let path = root.path().to_owned();
                let s = s.clone();
                std::thread::spawn(move || {
                    let journal = Journal::new(&path);
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
                    loop {
                        match journal.reserve(&s, request(n, 10, 1), 9007199254740991) {
                            Ok(_) => return true,
                            Err(error)
                                if error.code == "BUSY" && std::time::Instant::now() < deadline =>
                            {
                                std::thread::yield_now()
                            }
                            Err(error) if error.code == "ALLOWANCE_REQUIRED" => return false,
                            Err(error) => panic!("unexpected {}", error.code),
                        }
                    }
                })
            })
            .collect();
        let accepted = threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|accepted| *accepted)
            .count();
        assert_eq!(accepted, 5);
        assert_eq!(
            (
                Journal::new(root.path()).view(&s).unwrap().held,
                Journal::new(root.path()).view(&s).unwrap().remaining
            ),
            (50, 0)
        );
    }
    #[test]
    fn unresolved_holds_reserve_account_balance_across_chat_purses() {
        let root = tempfile::tempdir().unwrap();
        let journal = Journal::new(root.path());
        let a = scope();
        let mut b = a.clone();
        b.session = "second-chat".into();
        for s in [&a, &b] {
            journal
                .set_limit(s, 0, 20, &digest(b"test credential"), |_| Ok(()))
                .unwrap();
        }
        journal.reserve(&a, request(1, 10, 1), 10).unwrap();
        assert_eq!(
            journal.reserve(&b, request(2, 10, 1), 10).unwrap_err().code,
            "GENERATION_BALANCE_HELD"
        );
        journal
            .cancel_before_dispatch(&a, &request(1, 10, 1).request_id)
            .unwrap();
        journal.reserve(&b, request(2, 10, 1), 10).unwrap();
    }
    #[test]
    fn explicit_unlock_releases_a_lock_even_if_its_descriptor_was_inherited() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("lock");
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.try_lock().unwrap();
        let inherited = file.try_clone().unwrap();
        drop(JournalFileLock(file));
        let next = File::options().read(true).write(true).open(path).unwrap();
        next.try_lock().unwrap();
        next.unlock().unwrap();
        drop(inherited);
    }
}
