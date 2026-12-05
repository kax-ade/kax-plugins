use crate::build_runs::Limits;
use crate::coordinator::{DirectoryIdentity, Thread};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

pub type Result<T> = std::result::Result<T, String>;
pub const MAX_PARTS: usize = 16;
pub const MAX_TURNS: usize = 48;
pub const MAX_RUNS: usize = 64;
pub const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Check {
    pub id: String,
    pub title: String,
    pub program: String,
    pub args: Vec<String>,
    pub timeout_ms: u64,
}
impl Check {
    fn validate(&self) -> Result<()> {
        identifier(&self.id)?;
        text(&self.title, 200)?;
        text(&self.program, 8192)?;
        if self.program.contains(['\0', '\n', '\r'])
            || self.args.len() > 64
            || self.args.iter().any(|v| v.len() > 8192 || v.contains('\0'))
            || self.args.iter().map(String::len).sum::<usize>() > 32_000
            || !(1_000..=600_000).contains(&self.timeout_ms)
        {
            return Err(
                "A check needs bounded executable/arguments and a 1–600 second timeout.".into(),
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub operation_id: Uuid,
    pub title: String,
    pub prompt: String,
    pub vendor: String,
    pub model: Option<String>,
    pub total_ms: u64,
    pub wrap_ms: u64,
    pub parallel_workers: u8,
    pub mode: Mode,
    pub checks: Vec<Check>,
    pub automatic_landing: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    Goal,
    Duration,
}
impl Request {
    pub fn validate(&self) -> Result<()> {
        text(&self.title, 200)?;
        text(&self.prompt, 32_000)?;
        if self.operation_id.is_nil()
            || !matches!(self.vendor.as_str(), "claude" | "codex")
            || self
                .model
                .as_ref()
                .is_some_and(|v| v.trim().is_empty() || v.len() > 256)
            || !(60_000..=86_400_000).contains(&self.total_ms)
            || self.wrap_ms == 0
            || self.wrap_ms >= self.total_ms
            || !(1..=8).contains(&self.parallel_workers)
            || self.checks.is_empty()
            || self.checks.len() > 8
        {
            return Err("Choose a provider, a 1-minute–24-hour ceiling, smaller wrap reserve, 1–8 workers and 1–8 explicit checks.".into());
        }
        let mut ids = BTreeSet::new();
        for check in &self.checks {
            check.validate()?;
            if !ids.insert(&check.id) {
                return Err("Check identities must be distinct.".into());
            }
        }
        Ok(())
    }
    pub fn limits(&self) -> Limits {
        Limits {
            working_ms: self.total_ms,
            wrap_ms: self.wrap_ms,
            parallel_workers: self.parallel_workers,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Part {
    pub id: String,
    pub title: String,
    pub prompt: String,
    /// Exact files or a directory prefix ending in '/'. These are integration admission seams.
    pub owns: Vec<String>,
    pub outcomes: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Plan {
    pub summary: String,
    pub outcomes: Vec<String>,
    pub parts: Vec<Part>,
}
impl Plan {
    pub fn validate(&self) -> Result<()> {
        text(&self.summary, 4000)?;
        if serde_json::to_vec(self)
            .map_err(|error| error.to_string())?
            .len()
            > 16_000
        {
            return Err("The complete lead plan must fit its 16 KiB durable digest budget.".into());
        }
        if self.outcomes.is_empty()
            || self.outcomes.len() > 16
            || self.parts.is_empty()
            || self.parts.len() > MAX_PARTS
        {
            return Err("A plan needs 1–16 explicit required outcomes and named parts.".into());
        }
        for outcome in &self.outcomes {
            text(outcome, 2000)?;
        }
        let mut ids = BTreeSet::new();
        let mut seams: Vec<String> = vec![];
        for part in &self.parts {
            identifier(&part.id)?;
            text(&part.title, 200)?;
            text(&part.prompt, 16_000)?;
            if !ids.insert(&part.id)
                || part.owns.is_empty()
                || part.owns.len() > 32
                || part.outcomes.is_empty()
                || part.outcomes.len() > 16
            {
                return Err(
                    "Each distinct part needs owned paths and named required outcomes.".into(),
                );
            }
            if part.outcomes.iter().any(|o| !self.outcomes.contains(o)) {
                return Err("A part names an outcome outside the frozen plan.".into());
            }
            for seam in &part.owns {
                relative(seam, true)?;
                if seams
                    .iter()
                    .any(|other| overlap(&seam.to_ascii_lowercase(), other))
                {
                    return Err(
                        "Part ownership overlaps. Give each file or directory one owner.".into(),
                    );
                }
                seams.push(seam.to_ascii_lowercase());
            }
        }
        if self
            .outcomes
            .iter()
            .any(|outcome| !self.parts.iter().any(|p| p.outcomes.contains(outcome)))
        {
            return Err("Every required outcome needs an admitted part.".into());
        }
        Ok(())
    }
}
pub fn relative(value: &str, directory: bool) -> Result<()> {
    let path = if directory {
        value.strip_suffix('/').unwrap_or(value)
    } else {
        value
    };
    if !path.is_ascii()
        || path.is_empty()
        || path.len() > 512
        || path.contains(['\\', ':', '*', '?', '{', '}', '[', ']'])
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == ".." || p.eq_ignore_ascii_case(".git"))
    {
        return Err("Ownership needs relative exact files or directories ending in '/', using ASCII names, without traversal or patterns.".into());
    }
    Ok(())
}
fn overlap(a: &str, b: &str) -> bool {
    a == b
        || (a.ends_with('/') && b.starts_with(a))
        || (b.ends_with('/') && a.starts_with(b))
        || a.trim_end_matches('/') == b.trim_end_matches('/')
}
pub fn admitted_path(part: &Part, path: &str) -> bool {
    relative(path, false).is_ok()
        && part
            .owns
            .iter()
            .any(|seam| path == seam || seam.ends_with('/') && path.starts_with(seam))
}
fn identifier(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 64
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    {
        return Err("Use a bounded letter/number identity for parts and checks.".into());
    }
    Ok(())
}
pub fn text(value: &str, max: usize) -> Result<()> {
    if value.trim().is_empty() || value.len() > max || value.contains('\0') {
        return Err("Required text is empty or exceeds its limit.".into());
    }
    Ok(())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Preparing,
    Planning,
    AwaitingPlan,
    Working,
    Waiting,
    Stopping,
    Conflict,
    Paused,
    WrappingUp,
    Checking,
    ReadyToLand,
    RecoveryRequired,
    Closed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Control {
    None,
    Stop,
    Wrap,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskPhase {
    Prepared,
    Dispatching,
    Running,
    Settling,
    Completed,
    Failed,
    Uncertain,
    Integrated,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskRole {
    Lead,
    Review,
    Worker,
    Repair,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Task {
    pub id: Uuid,
    pub role: TaskRole,
    pub instruction: String,
    pub review_base: Option<String>,
    pub part: Option<Part>,
    pub thread: Option<Thread>,
    pub session_id: Option<String>,
    pub phase: TaskPhase,
    pub input_accepted: bool,
    pub error: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Evidence {
    pub commit: String,
    pub check_id: String,
    pub command_sha256: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub output_sha256: String,
    pub output: String,
    pub omitted_bytes: u64,
    pub elapsed_ms: u64,
    pub unchanged: bool,
}
impl Evidence {
    pub fn passed(&self) -> bool {
        self.exit_code == Some(0) && !self.timed_out && self.unchanged
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IntentKind {
    Merge,
    Check,
    Land,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Intent {
    pub id: Uuid,
    pub kind: IntentKind,
    pub before: String,
    pub source: String,
    pub branch: String,
    pub task_id: Option<Uuid>,
    pub check_id: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LandingRepairStage {
    Preparing,
    Prepared,
    Accepting,
    Accepted,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LandingRepair {
    pub operation_id: Uuid,
    pub source: String,
    pub source_thread: Thread,
    pub destination: String,
    pub destination_branch: String,
    pub stage: LandingRepairStage,
    pub thread: Option<Thread>,
    pub result: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Record {
    pub version: u32,
    pub id: Uuid,
    pub revision: u64,
    pub runtime: Uuid,
    pub owner: String,
    pub machine_id: String,
    pub conversation: String,
    pub root: DirectoryIdentity,
    pub repository: DirectoryIdentity,
    pub origin_head: String,
    pub origin_branch: String,
    pub request: Request,
    pub phase: Phase,
    pub control: Control,
    pub integration_operation: Uuid,
    pub integration: Option<Thread>,
    pub intent: Option<Intent>,
    pub plan: Option<Plan>,
    pub plan_accepted: bool,
    pub tasks: Vec<Task>,
    pub evidence: Vec<Evidence>,
    pub first_passing: Option<String>,
    pub latest_passing: Option<String>,
    pub landed: Option<String>,
    #[serde(default)]
    pub observed_delivery: Option<String>,
    #[serde(default)]
    pub landing_repairs: Vec<LandingRepair>,
    pub reviewed_commit: Option<String>,
    pub review: Option<Review>,
    #[serde(default)]
    pub judgments: Vec<super::judge::Judgment>,
    pub worked_ms: u64,
    pub message: String,
    pub events: Vec<String>,
    pub omitted_events: u64,
}
impl Record {
    pub fn pending_landing_repair(&self) -> bool {
        self.landing_repairs
            .last()
            .is_some_and(|repair| repair.stage != LandingRepairStage::Accepted)
    }
    pub fn landing_destination(&self) -> (&str, &str) {
        self.landing_repairs
            .last()
            .filter(|repair| repair.stage == LandingRepairStage::Accepted)
            .map_or((&self.origin_head, &self.origin_branch), |repair| {
                (&repair.destination, &repair.destination_branch)
            })
    }
    pub fn validate(&self) -> Result<()> {
        self.request.validate()?;
        if self.version != 1
            || self.id.is_nil()
            || self.runtime.is_nil()
            || self.revision == 0
            || self.integration_operation.is_nil()
            || self.request.operation_id != self.id
            || self.landing_repairs.len() > 8
            || self
                .observed_delivery
                .as_ref()
                .is_some_and(|head| !crate::coordinator::git::sha(head))
            || self.tasks.len() > MAX_TURNS
            || self.evidence.len() > 128
            || self.judgments.len() > super::judge::MAX_JUDGMENTS
            || self.events.len() > 128
            || !crate::coordinator::git::sha(&self.origin_head)
            || !self.origin_branch.starts_with("refs/heads/")
            || self.origin_branch.len() > 1024
            || self.plan_accepted && self.plan.is_none()
            || !self.root.canonical.is_absolute()
            || !self.repository.canonical.is_absolute()
            || self.message.len() > 8000
            || self.events.iter().any(|event| event.len() > 8000)
        {
            return Err("Invalid or unsupported durable execution record.".into());
        }
        text(&self.owner, 256)?;
        text(&self.conversation, 256)?;
        text(&self.machine_id, 256)?;
        let mut judgments = BTreeSet::new();
        for judgment in &self.judgments {
            judgment.validate()?;
            if !judgments.insert(judgment.id)
                || judgment.build.owner_id != self.owner
                || judgment.build.machine_id != self.machine_id
            {
                return Err("Judge custody disagrees with this build owner or machine.".into());
            }
        }
        if let Some(plan) = &self.plan {
            plan.validate()?;
        }
        let mut sessions = BTreeSet::new();
        let mut tasks = BTreeSet::new();
        let validate_thread = |thread: &Thread, operation: Uuid| -> Result<()> {
            crate::coordinator::Project {
                version: 1,
                root: self.root.clone(),
                repository: self.repository.clone(),
                runtime: self.runtime,
                threads: vec![thread.clone()],
            }
            .validate()?;
            if thread.operation_id != operation
                || thread.repository != self.repository
                || thread.worktree == self.root.canonical
                || !thread.worktree.is_absolute()
                || thread
                    .worktree_identity
                    .as_ref()
                    .is_none_or(|identity| identity.canonical != thread.worktree)
                || thread.git_dir.is_none()
            {
                return Err("Execution worktree attribution is inconsistent.".into());
            }
            Ok(())
        };
        if let Some(thread) = &self.integration {
            validate_thread(thread, self.integration_operation)?;
        }
        let mut repair_operations = BTreeSet::new();
        for repair in &self.landing_repairs {
            if repair.operation_id.is_nil()
                || !repair_operations.insert(repair.operation_id)
                || !crate::coordinator::git::sha(&repair.source)
                || !crate::coordinator::git::sha(&repair.destination)
                || repair.destination_branch != self.origin_branch
                || repair
                    .result
                    .as_ref()
                    .is_some_and(|head| !crate::coordinator::git::sha(head))
                || matches!(
                    repair.stage,
                    LandingRepairStage::Accepting | LandingRepairStage::Accepted
                ) && repair.result.is_none()
                || repair.stage != LandingRepairStage::Preparing && repair.thread.is_none()
            {
                return Err("Invalid retained landing repair attribution.".into());
            }
            validate_thread(&repair.source_thread, repair.source_thread.operation_id)?;
            if let Some(thread) = &repair.thread {
                validate_thread(thread, repair.operation_id)?;
            }
        }
        for task in &self.tasks {
            text(&task.instruction, 64_000)?;
            if task
                .review_base
                .as_ref()
                .is_some_and(|base| !crate::coordinator::git::sha(base))
            {
                return Err("Invalid repair-review revision.".into());
            }
            if task.id.is_nil()
                || !tasks.insert(task.id)
                || task
                    .session_id
                    .as_ref()
                    .is_some_and(|s| Uuid::parse_str(s).is_err() || !sessions.insert(s))
            {
                return Err("Duplicate or invalid durable task/session identity.".into());
            }
            if !matches!(task.phase, TaskPhase::Prepared | TaskPhase::Failed)
                && task.thread.is_none()
            {
                return Err("A native task has no admitted worktree.".into());
            }
            if let Some(thread) = &task.thread {
                validate_thread(thread, task.id)?;
            }
            if matches!(task.role, TaskRole::Worker | TaskRole::Repair) != task.part.is_some()
                || task.error.as_ref().is_some_and(|error| error.len() > 8000)
            {
                return Err("Execution task ownership is inconsistent.".into());
            }
            if let Some(part) = &task.part {
                if self
                    .plan
                    .as_ref()
                    .is_none_or(|plan| !plan.parts.iter().any(|original| original == part))
                {
                    return Err("Worker request differs from its owner-reviewed part.".into());
                }
            }
            if matches!(
                task.phase,
                TaskPhase::Dispatching
                    | TaskPhase::Running
                    | TaskPhase::Settling
                    | TaskPhase::Completed
                    | TaskPhase::Integrated
            ) && task.session_id.is_none()
            {
                return Err("A dispatched task lacks its immutable native target.".into());
            }
        }
        for e in &self.evidence {
            if !crate::coordinator::git::sha(&e.commit)
                || !self.request.checks.iter().any(|c| c.id == e.check_id)
                || e.output.len() > 8192
                || [&e.command_sha256, &e.output_sha256].iter().any(|digest| {
                    digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
            {
                return Err("Invalid exact-revision check evidence.".into());
            }
        }
        if let Some(intent) = &self.intent {
            if intent.id.is_nil()
                || !crate::coordinator::git::sha(&intent.before)
                || !crate::coordinator::git::sha(&intent.source)
                || !intent.branch.starts_with("refs/heads/")
                || intent.branch.len() > 1024
                || intent.task_id.is_some_and(|id| !tasks.contains(&id))
                || intent
                    .check_id
                    .as_ref()
                    .is_some_and(|id| !self.request.checks.iter().any(|check| &check.id == id))
            {
                return Err("Invalid durable execution intent.".into());
            }
        }
        for commit in [
            &self.first_passing,
            &self.latest_passing,
            &self.landed,
            &self.reviewed_commit,
        ]
        .into_iter()
        .flatten()
        {
            if !crate::coordinator::git::sha(commit) {
                return Err("Invalid retained revision.".into());
            }
        }
        if let Some(review) = &self.review {
            review.validate(self.plan.as_ref().ok_or("Review has no approved plan.")?)?;
        }
        Ok(())
    }
    pub fn event(&mut self, message: &str) -> Result<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or("Execution revision exhausted.")?;
        self.message = message.chars().take(2000).collect();
        self.events.push(self.message.clone());
        if self.events.len() > 128 {
            self.events.remove(0);
            self.omitted_events = self
                .omitted_events
                .checked_add(1)
                .ok_or("Event counter exhausted.")?;
        }
        Ok(())
    }
    pub fn exact_checks_passed(&self, commit: &str) -> bool {
        self.request.checks.iter().all(|check| {
            self.evidence
                .iter()
                .rev()
                .find(|e| e.commit == commit && e.check_id == check.id)
                .is_some_and(Evidence::passed)
        })
    }
    pub fn active_workers(&self) -> usize {
        self.tasks
            .iter()
            .filter(|task| {
                matches!(task.role, TaskRole::Worker | TaskRole::Repair)
                    && matches!(
                        task.phase,
                        TaskPhase::Dispatching | TaskPhase::Running | TaskPhase::Settling
                    )
            })
            .count()
    }
    pub fn may_start_worker(&self) -> bool {
        self.phase == Phase::Working
            && self.plan_accepted
            && self.control == Control::None
            && self.active_workers() < usize::from(self.request.parallel_workers)
            && self.tasks.len() < MAX_TURNS
            && self.worked_ms < self.request.total_ms.saturating_sub(self.request.wrap_ms)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Review {
    pub complete: bool,
    pub summary: String,
    pub repairs: Vec<RepairRequest>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepairRequest {
    pub part_id: String,
    pub prompt: String,
}
impl Review {
    pub fn validate(&self, plan: &Plan) -> Result<()> {
        text(&self.summary, 4000)?;
        let mut ids = BTreeSet::new();
        if self.repairs.len() > MAX_PARTS || self.complete && !self.repairs.is_empty() {
            return Err("Lead review is inconsistent or exceeds its bound.".into());
        }
        for repair in &self.repairs {
            text(&repair.prompt, 8000)?;
            if !ids.insert(&repair.part_id)
                || !plan.parts.iter().any(|part| part.id == repair.part_id)
            {
                return Err("Lead repair names an unknown or duplicate part.".into());
            }
        }
        Ok(())
    }
}
