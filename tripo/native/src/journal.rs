//! Strict, private, process-locked receipts. A flushed sending intent is never replayed.
use super::{
    client::{identifier, MAX_MODEL},
    fail, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
#[cfg(not(windows))]
use std::{fs::OpenOptions, io::Write};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Scope {
    pub session: String,
    pub root: String,
    pub identity: String,
}
impl Scope {
    #[cfg(unix)]
    pub fn new(session: &str, root: &str) -> Result<Self> {
        let metadata = std::fs::symlink_metadata(root).map_err(io)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(changed());
        }
        let identity = {
            use std::os::unix::fs::MetadataExt;
            format!("{}:{}", metadata.dev(), metadata.ino())
        };
        Ok(Self {
            session: session.into(),
            root: root.into(),
            identity,
        })
    }
    #[cfg(windows)]
    pub fn new(session: &str, root: &str) -> Result<Self> {
        let id = cadre_daemon_support::win_fs::physical_identity(Path::new(root))
            .map_err(|_| changed())?;
        if !id.is_dir {
            return Err(changed());
        }
        Ok(Self {
            session: session.into(),
            root: root.into(),
            identity: format!("{}:{}", id.volume, id.file_id),
        })
    }
    #[cfg(not(any(unix, windows)))]
    pub fn new(_session: &str, _root: &str) -> Result<Self> {
        Err(fail(
            "TRIPO_PLATFORM",
            "Tripo membership jobs require the local macOS or Windows desktop.",
        ))
    }
    pub fn check(&self) -> Result<()> {
        if Self::new(&self.session, &self.root)? == *self {
            Ok(())
        } else {
            Err(changed())
        }
    }
}
fn changed() -> super::Error {
    fail(
        "TRIPO_SCOPE_CHANGED",
        "The original physical workspace changed. Its jobs remain retained.",
    )
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Spec {
    /// Provider operation selected by the owner review. Older receipts omitted this and are text.
    #[serde(default = "default_tool")]
    pub tool: String,
    pub prompt: String,
    pub faces: u64,
    pub keep_private: bool,
    pub public: bool,
    pub custody: Option<Value>,
    /// Relative workspace pictures, frozen by fingerprint before provider dispatch.
    #[serde(default)]
    pub pictures: Vec<Picture>,
    /// Provider project changed by rig/animate operations.
    #[serde(default)]
    pub source_project: Option<String>,
    #[serde(default)]
    pub rig: Option<String>,
    #[serde(default)]
    pub animations: Vec<String>,
}

fn default_tool() -> String {
    "text-model".into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Picture {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
    pub format: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Job {
    pub id: String,
    pub scope: Scope,
    pub account: String,
    pub spec: Spec,
    pub status: String,
    pub sent_at: u64,
    pub before: Vec<String>,
    pub operator: Option<String>,
    pub project: Option<String>,
    pub export_operator: Option<String>,
    pub progress: u64,
    pub export_attempted: bool,
    pub original: bool,
    pub uncertain_charge: bool,
    #[serde(default)]
    pub uncertain_export_charge: bool,
    pub adopted: bool,
    pub error: Option<String>,
    pub result_bytes: Option<u64>,
    pub sha256: Option<String>,
}
impl Job {
    pub fn view(&self) -> Value {
        json!({"id":self.id,"accountId":self.account,"status":self.status,"progress":self.progress,"operator":self.operator,"project":self.project,"tool":self.spec.tool,"prompt":self.spec.prompt,"faces":self.spec.faces,"public":self.spec.public,"pictures":self.spec.pictures.iter().map(|p| json!({"path":p.path,"sha256":p.sha256,"bytes":p.bytes,"format":p.format})).collect::<Vec<_>>(),"sourceProject":self.spec.source_project,"rig":self.spec.rig,"animations":self.spec.animations,"sentAt":self.sent_at,"error":self.error,"uncertainCharge":self.uncertain_charge,"uncertainExportCharge":self.uncertain_export_charge,"original":self.original,"adopted":self.adopted,"result":{"bytes":self.result_bytes,"sha256":self.sha256,"filename":"result.glb"}})
    }
    pub fn blocks(&self) -> bool {
        self.uncertain_charge
            || self.uncertain_export_charge
            || !matches!(self.status.as_str(), "completed" | "failed")
    }
    pub fn validate(&self) -> Result<()> {
        if uuid::Uuid::parse_str(&self.id).is_err()
            || identifier(&json!(self.account)).is_none()
            || self.scope.root.len() > 4096
            || self.scope.session.is_empty()
            || self.scope.session.len() > 256
            || self.scope.identity.len() > 100
            || (self.spec.tool == "text-model" && self.spec.prompt.trim().is_empty())
            || self.spec.prompt.chars().count() > 1000
            || !(1000..=100000).contains(&self.spec.faces)
            || ![
                "text-model",
                "image-model",
                "multiview-model",
                "rig",
                "animate",
                "simplify",
                "retexture",
            ]
            .contains(&self.spec.tool.as_str())
            || self.spec.pictures.len() > 4
            || (self.spec.tool == "image-model" && self.spec.pictures.len() != 1)
            || (self.spec.tool == "multiview-model" && self.spec.pictures.len() != 4)
            || (!matches!(self.spec.tool.as_str(), "image-model" | "multiview-model")
                && !self.spec.pictures.is_empty())
            || self.spec.pictures.iter().any(|p| {
                p.path.is_empty()
                    || p.path.len() > 4096
                    || Path::new(&p.path).is_absolute()
                    || Path::new(&p.path).components().any(|component| {
                        matches!(
                            component,
                            std::path::Component::ParentDir
                                | std::path::Component::RootDir
                                | std::path::Component::Prefix(_)
                        )
                    })
                    || p.sha256.len() != 64
                    || p.bytes == 0
                    || p.bytes > 20 * 1024 * 1024
                    || !["png", "jpg", "webp"].contains(&p.format.as_str())
            })
            || self
                .spec
                .source_project
                .as_ref()
                .is_some_and(|p| identifier(&json!(p)).is_none())
            || self
                .spec
                .rig
                .as_ref()
                .is_some_and(|p| identifier(&json!(p)).is_none())
            || (self.spec.tool == "animate" && self.spec.rig.is_none())
            || (matches!(
                self.spec.tool.as_str(),
                "rig" | "animate" | "simplify" | "retexture"
            ) && self.spec.source_project.is_none())
            || self.spec.animations.len() > 5
            || self
                .spec
                .animations
                .iter()
                .any(|p| p.is_empty() || p.len() > 128)
            || self
                .spec
                .custody
                .as_ref()
                .is_some_and(|v| v.to_string().len() > 16000)
            || ![
                "approved",
                "sending",
                "working",
                "uncertain",
                "export_ready",
                "exporting",
                "export_uncertain",
                "retrieving",
                "completed",
                "failed",
            ]
            .contains(&self.status.as_str())
            || self.before.len() > 20
            || self.before.iter().any(|v| identifier(&json!(v)).is_none())
            || [&self.operator, &self.project, &self.export_operator]
                .iter()
                .any(|v| v.as_ref().is_some_and(|v| identifier(&json!(v)).is_none()))
            || self.error.as_ref().is_some_and(|s| s.len() > 512)
            || self.progress > 100
            || self.result_bytes.is_some_and(|v| v > MAX_MODEL as u64)
            || self
                .sha256
                .as_ref()
                .is_some_and(|s| s.len() != 64 || !s.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            return Err(corrupt());
        }
        Ok(())
    }
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    version: u32,
    jobs: Vec<Job>,
    #[serde(default)]
    exceptions: Vec<CoinReceipt>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CoinReceipt {
    pub id: String,
    pub scope: Scope,
    pub tripo_account: String,
    pub revision: String,
    pub zero_account: String,
    pub server: String,
    pub request: Value,
    pub reason: String,
    pub detail: String,
    pub failed_job: Option<String>,
    pub connection: String,
    pub confirmed_at: u64,
    pub expires_at: u64,
    pub generation: u64,
}
pub(super) struct JournalLock(File);

impl Drop for JournalLock {
    fn drop(&mut self) {
        // A forked child can retain the open file description until exec.
        let _ = self.0.unlock();
    }
}

pub(super) struct Journal {
    root: PathBuf,
}
impl Journal {
    pub fn new(state: &Path) -> Self {
        Self {
            root: state.join("tripo-membership"),
        }
    }
    fn directory(&self) -> Result<()> {
        std::fs::create_dir_all(&self.root).map_err(io)?;
        let metadata = std::fs::symlink_metadata(&self.root).map_err(io)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(corrupt());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.root, std::fs::Permissions::from_mode(0o700))
                .map_err(io)?;
        }
        Ok(())
    }
    /// Held across provider calls, in addition to atomic per-write journal locking.
    /// A separate router/process cannot act on a stale pre-intent state while this lease lives.
    pub fn operation(&self) -> Result<JournalLock> {
        self.directory()?;
        let file = self.open(&self.root.join(".operation.lock"), true)?;
        file.try_lock().map_err(|_|fail("TRIPO_BUSY","Another native process is working on retained Tripo tasks. Retry the read; nothing was resubmitted."))?;
        Ok(JournalLock(file))
    }
    fn open(&self, path: &Path, create: bool) -> Result<File> {
        #[cfg(windows)]
        {
            let name = path
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .ok_or_else(corrupt)?;
            cadre_daemon_support::win_fs::open_private_file(&self.root, name, create).map_err(
                |err| {
                    if err.kind() == std::io::ErrorKind::InvalidInput {
                        corrupt()
                    } else {
                        io(err)
                    }
                },
            )
        }
        #[cfg(not(windows))]
        {
            let mut options = OpenOptions::new();
            options.read(true).write(create).create(create);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let file = options.open(path).map_err(io)?;
            if !file.metadata().map_err(io)?.is_file() {
                return Err(corrupt());
            }
            Ok(file)
        }
    }
    fn with<T>(&self, f: impl FnOnce(&mut Data) -> Result<T>, write: bool) -> Result<T> {
        self.directory()?;
        let lock = self.open(&self.root.join(".lock"), true)?;
        // Wait only for the journal lock, before executing f. Provider calls are never retried here.
        let started = std::time::Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(_) if started.elapsed() < std::time::Duration::from_millis(100) => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => {
                    return Err(fail(
                        "TRIPO_BUSY",
                        "Another native Tripo operation is updating the job journal. Retry the read.",
                    ));
                }
            }
        }
        let _lock = JournalLock(lock);
        let path = self.root.join("jobs.json");
        let mut data = if path.try_exists().map_err(io)? {
            let file = self.open(&path, false)?;
            if file.metadata().map_err(io)?.len() > 4 * 1024 * 1024 {
                return Err(corrupt());
            }
            let mut bytes = vec![];
            file.take(4 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(io)?;
            let mut raw: Value = serde_json::from_slice(&bytes).map_err(|_| corrupt())?;
            // Pre-field receipts cannot prove an attempted export without an operator settled.
            // Preserve that ambiguity, including after an earlier original-output recovery.
            if let Some(jobs) = raw["jobs"].as_array_mut() {
                for job in jobs {
                    if job.get("uncertainExportCharge").is_none() {
                        let uncertain =
                            job["exportAttempted"] == true && job["exportOperator"].is_null();
                        job["uncertainExportCharge"] = json!(uncertain);
                    }
                }
            }
            serde_json::from_value::<Data>(raw).map_err(|_| corrupt())?
        } else {
            Data {
                version: 1,
                jobs: vec![],
                exceptions: vec![],
            }
        };
        if data.version != 1 || data.jobs.len() > 256 || data.exceptions.len() > 256 {
            return Err(corrupt());
        }
        for receipt in &data.exceptions {
            if uuid::Uuid::parse_str(&receipt.id).is_err()
                || !["person_asked", "tripo_failed"].contains(&receipt.reason.as_str())
                || receipt.detail.is_empty()
                || receipt.detail.len() > 512
                || receipt.request.to_string().len() > 24000
                || receipt.connection.len() > 4096
                || receipt.zero_account.len() > 256
                || receipt.server.len() > 256
                || receipt.scope.root.len() > 4096
            {
                return Err(corrupt());
            }
        }
        let mut ids = std::collections::HashSet::new();
        let mut operators = std::collections::HashSet::new();
        for job in &data.jobs {
            job.validate()?;
            if !ids.insert(&job.id)
                || job
                    .operator
                    .as_ref()
                    .is_some_and(|op| !operators.insert((&job.account, op)))
            {
                return Err(corrupt());
            }
        }
        let result = f(&mut data)?;
        if write {
            for job in &data.jobs {
                job.validate()?;
            }
            let bytes = serde_json::to_vec(&data).map_err(|_| corrupt())?;
            if bytes.len() > 4 * 1024 * 1024 {
                return Err(fail(
                    "TRIPO_HISTORY_FULL",
                    "Tripo history reached its native storage limit. No new work was sent.",
                ));
            }
            self.publish("jobs.json", &bytes)?;
        }
        Ok(result)
    }
    fn publish(&self, name: &str, bytes: &[u8]) -> Result<()> {
        #[cfg(windows)]
        {
            cadre_daemon_support::win_fs::write_atomic(&self.root, Path::new(name), bytes, true)
                .map_err(io)
        }
        #[cfg(not(windows))]
        {
            let path = self.root.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }
            let result = (|| {
                let mut file = options.open(&path).map_err(io)?;
                file.write_all(bytes)
                    .and_then(|_| file.sync_all())
                    .map_err(io)?;
                drop(file);
                std::fs::rename(&path, self.root.join(name)).map_err(io)?;
                #[cfg(unix)]
                {
                    File::open(&self.root)
                        .and_then(|dir| dir.sync_all())
                        .map_err(io)?;
                }
                Ok(())
            })();
            let _ = std::fs::remove_file(path);
            result
        }
    }
    pub fn list(&self, scope: &Scope, account: &str) -> Result<Vec<Job>> {
        self.with(
            |data| {
                Ok(data
                    .jobs
                    .iter()
                    .filter(|j| j.scope == *scope && j.account == account)
                    .cloned()
                    .collect())
            },
            false,
        )
    }
    pub fn get(&self, scope: &Scope, account: &str, id: &str) -> Result<Job> {
        self.list(scope, account)?
            .into_iter()
            .find(|j| j.id == id)
            .ok_or_else(|| {
                fail(
                    "TRIPO_JOB_UNKNOWN",
                    "This job is not in the original account, chat and physical workspace.",
                )
            })
    }
    pub fn begin(&self, job: Job) -> Result<()> {
        self.with(|data| {
            if data.jobs.len()>=256 {return Err(fail("TRIPO_HISTORY_FULL", "Tripo retains 256 native jobs. No new task was sent."));}
            if data.jobs.iter().any(|j| j.id==job.id) {return Err(fail("TRIPO_DUPLICATE", "This request was already admitted. Read its retained job."));}
            if data.jobs.iter().any(|j| j.account==job.account && j.blocks()) {return Err(fail("TRIPO_UNRESOLVED", "This account has unresolved native work. Retrieve or inspect it before another generation."));}
            data.jobs.push(job); Ok(())
        },true)
    }
    pub fn update(&self, job: &Job) -> Result<()> {
        self.with(
            |data| {
                if data.jobs.iter().any(|j| {
                    j.id != job.id
                        && j.account == job.account
                        && j.operator.is_some()
                        && j.operator == job.operator
                }) {
                    return Err(fail(
                        "TRIPO_CANDIDATE_USED",
                        "This provider task is already retained for another request.",
                    ));
                }
                let current = data
                    .jobs
                    .iter_mut()
                    .find(|j| j.id == job.id && j.scope == job.scope && j.account == job.account)
                    .ok_or_else(corrupt)?;
                *current = job.clone();
                Ok(())
            },
            true,
        )
    }
    pub fn cache(&self, job: &Job, bytes: &[u8]) -> Result<()> {
        job.validate()?;
        self.directory()?;
        self.publish(&format!("{}.glb", job.id), bytes)
    }
    #[allow(dead_code)] // read by tripo::coins::Router::coin_gate (exercised in tripo::tests)
    pub fn exception(&self, id: &str) -> Result<CoinReceipt> {
        self.with(
            |data| {
                data.exceptions
                    .iter()
                    .find(|r| r.id == id)
                    .cloned()
                    .ok_or_else(|| {
                        fail(
                            "TRIPO_COIN_REVIEW_REQUIRED",
                            "Review an explicit coin-route exception for this exact request.",
                        )
                    })
            },
            false,
        )
    }
    pub fn confirm_exception(&self, receipt: CoinReceipt) -> Result<()> {
        self.with(
            |data| {
                if data.exceptions.len() >= 256
                    || data.exceptions.iter().any(|r| r.id == receipt.id)
                {
                    return Err(fail(
                        "TRIPO_HISTORY_FULL",
                        "The coin-exception receipt cannot be retained. Nothing was dispatched.",
                    ));
                }
                data.exceptions.push(receipt);
                Ok(())
            },
            true,
        )
    }
    pub fn bytes(&self, job: &Job) -> Result<Vec<u8>> {
        job.validate()?;
        let file = self.open(&self.root.join(format!("{}.glb", job.id)), false)?;
        if file.metadata().map_err(io)?.len() > MAX_MODEL as u64 {
            return Err(corrupt());
        }
        let mut bytes = vec![];
        file.take(MAX_MODEL as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        if Some(bytes.len() as u64) != job.result_bytes || Some(super::digest(&bytes)) != job.sha256
        {
            return Err(fail(
                "TRIPO_RESULT_CHANGED",
                "The retained model bytes changed. Retrieve the original output again.",
            ));
        }
        Ok(bytes)
    }
}
fn io(_: std::io::Error) -> super::Error {
    fail("TRIPO_JOURNAL_IO", "Tripo native receipts could not be safely read or flushed. Existing work was preserved; nothing is replayed.")
}
fn corrupt() -> super::Error {
    fail("TRIPO_JOURNAL_INVALID", "Tripo receipts are invalid. Repair the native journal before new work; no existing task was replayed.")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn operation_releases_lock_while_an_inherited_descriptor_is_open() {
        let state = tempfile::tempdir().unwrap();
        let journal = Journal::new(state.path());
        let operation = journal.operation().unwrap();
        let inherited = operation.0.try_clone().unwrap();
        drop(operation);
        let next = journal.operation().unwrap();
        drop(inherited);
        drop(next);
    }
}
