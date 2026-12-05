//! Durable custody prerequisite for coordinated builds. Nothing registers this library with a
//! command, starts a process, verifies a game, or interprets stored metadata as execution proof.
//! Production callers must share one OS-user-wide authority independent of daemon state roots.
//! Public construction currently requires Unix directory synchronization. Windows refuses;
//! its test-only state-machine constructor establishes no machine-crash durability.

mod clock;
mod store;

pub use clock::ActiveClock;
pub use store::RunStore;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

const VERSION: u32 = 1;
const MAX_RUNS: usize = 64;
const MAX_EVENTS: usize = 128;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_SESSIONS: usize = 128;

/// Admission failures never authorize a model request or release existing project custody.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("build custody I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid build custody: {0}")]
    Invalid(String),
    #[error("this project already belongs to an unfinished build")]
    Occupied,
    #[error("the build revision or runtime generation changed")]
    Stale,
    #[error("build custody capacity reached; no unfinished records were removed")]
    Capacity,
    #[error("this transition is unavailable for the build's current phase")]
    Phase,
    #[error("the interrupted active interval is uncertain; automatic spending is blocked")]
    UncertainClock,
    #[error(
        "journal was replaced but directory durability is uncertain; reconcile expected revisions before acting"
    )]
    DurabilityUncertain {
        expected: Vec<Fence>,
        #[source]
        source: std::io::Error,
    },
}

type Result<T> = std::result::Result<T, Error>;

/// Reviewed run limits; these are admission data, not an implemented worker scheduler.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub working_ms: u64,
    pub wrap_ms: u64,
    pub parallel_workers: u8,
}

impl Limits {
    fn validate(&self) -> Result<()> {
        if !(60_000..=86_400_000).contains(&self.working_ms)
            || self.wrap_ms == 0
            || self.wrap_ms >= self.working_ms
            || !(1..=8).contains(&self.parallel_workers)
        {
            return Err(invalid(
                "invalid working time, wrap reserve or worker ceiling",
            ));
        }
        Ok(())
    }
}

/// Immutable admission request, retained exactly for retries even if the folder later disappears.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Admission {
    #[serde(default, skip_serializing_if = "Purpose::is_build")]
    pub purpose: Purpose,
    pub operation_id: Uuid,
    pub owner: String,
    pub conversation_session_id: String,
    pub project_root: String,
    pub snapshot_sha256: String,
    pub limits: Limits,
}

/// Shared project custody can protect an explicit coordinator without activating a timed build.
/// Omitted on older documents means a timed build; older readers refuse the new field safely.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Purpose {
    #[default]
    Build,
    Coordinator,
}
impl Purpose {
    fn is_build(&self) -> bool {
        *self == Self::Build
    }
}

impl Admission {
    fn validate(&self) -> Result<()> {
        self.limits.validate()?;
        bounded(&self.owner, 256)?;
        bounded(&self.conversation_session_id, 256)?;
        bounded(&self.project_root, 8192)?;
        if !std::path::Path::new(&self.project_root).is_absolute() {
            return Err(invalid("project root must be absolute"));
        }
        if self.snapshot_sha256.len() != 64
            || !self
                .snapshot_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || self.operation_id.is_nil()
        {
            return Err(invalid("invalid snapshot digest or operation identity"));
        }
        Ok(())
    }
}

/// Separate phases prevent a completed worker or accepted reservation from implying delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Reserved,
    Active,
    Waiting,
    Paused,
    WrappingUp,
    RecoveryRequired,
    Closed,
}

/// Execution callers may assert configured checks and guarded landing, separately from game health.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Stopped,
    Failed,
    Incomplete,
    Abandoned,
    CheckedAndLanded,
}

/// Native caller attribution. These receipts do not prove a process is alive or settled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "role", deny_unknown_fields)]
pub enum SessionRole {
    // A struct variant is intentional: Serde's internally tagged unit variants ignore extra keys.
    Lead {},
    LeadTurn { turn_id: Uuid },
    Worker { worker_id: Uuid },
}

/// A cumulative generation-local clock sample; replays never charge the same interval twice.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockState {
    pub worked_ms: u64,
    pub active_sample_ms: u64,
    pub uncertain: bool,
}

impl ClockState {
    fn charge(&mut self, active_ms: u64) -> Result<()> {
        let added = active_ms
            .checked_sub(self.active_sample_ms)
            .ok_or_else(|| invalid("active time sample moved backwards"))?;
        self.worked_ms = self
            .worked_ms
            .checked_add(added)
            .ok_or_else(|| invalid("active time overflow"))?;
        self.active_sample_ms = active_ms;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventKind {
    Reserved,
    Activated,
    Checkpoint,
    Waiting,
    Paused,
    Resumed,
    WrapRequested,
    SessionReceipt,
    RecoveryRequired,
    Closed,
    PausedAdopted,
    CoordinatorReconciled,
    BuildAbandoned,
}

/// Provider facts are explicit; an unknown reset or unresolved prerequisite cannot ordinary-resume.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind", deny_unknown_fields)]
pub enum WaitReason {
    Approval,
    OwnerDecision,
    BuildRepair,
    ProviderReset { reset_unix_ms: Option<u64> },
    ExternalPrerequisite { code: String },
}

impl WaitReason {
    fn validate(&self) -> Result<()> {
        if let Self::ExternalPrerequisite { code } = self {
            bounded(code, 256)?;
        }
        Ok(())
    }
    fn requires_reconciliation(&self) -> bool {
        matches!(
            self,
            Self::ProviderReset {
                reset_unix_ms: None
            } | Self::ExternalPrerequisite { .. }
        )
    }
}

/// The facts at this event, retained independently of the latest run snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventState {
    pub canonical_root: String,
    pub generation: u64,
    pub runtime_owner: Uuid,
    pub phase: Phase,
    pub clock: ClockState,
    pub wait_reason: Option<WaitReason>,
    pub outcome: Option<Outcome>,
    pub wrap_requested: bool,
}

/// Ordered journal positions never depend on wall-clock ordering. Session payloads are receipts,
/// and close settlement assertions remain caller assertions, not observed process evidence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalEvent {
    pub sequence: u64,
    pub kind: EventKind,
    pub state: EventState,
    pub session_receipt: Option<(String, SessionRole)>,
    pub settled_sessions: Option<Vec<String>>,
}

/// A committed run snapshot plus bounded audit history. No field is a game-health assertion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub id: Uuid,
    pub generation: u64,
    pub revision: u64,
    pub runtime_owner: Uuid,
    pub admission: Admission,
    pub canonical_root: String,
    pub phase: Phase,
    pub clock: ClockState,
    pub wait_reason: Option<WaitReason>,
    pub outcome: Option<Outcome>,
    pub sessions: BTreeMap<String, SessionRole>,
    pub journal: Vec<JournalEvent>,
    pub omitted_events: u64,
    pub wrap_requested: bool,
}

impl Run {
    /// Fence an asynchronous result against both the durable revision and runtime generation.
    #[must_use]
    pub fn fence(&self) -> Fence {
        Fence {
            id: self.id,
            generation: self.generation,
            revision: self.revision,
        }
    }

    /// Uncertainty never turns the last checkpoint into automatically spendable time.
    #[must_use]
    pub fn spendable_ms(&self) -> u64 {
        if self.clock.uncertain || matches!(self.phase, Phase::RecoveryRequired | Phase::Closed) {
            0
        } else {
            self.admission
                .limits
                .working_ms
                .saturating_sub(self.clock.worked_ms)
        }
    }

    fn state(&self) -> EventState {
        EventState {
            canonical_root: self.canonical_root.clone(),
            generation: self.generation,
            runtime_owner: self.runtime_owner,
            phase: self.phase,
            clock: self.clock.clone(),
            wait_reason: self.wait_reason.clone(),
            outcome: self.outcome,
            wrap_requested: self.wrap_requested,
        }
    }

    fn event(&mut self, kind: EventKind) -> Result<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("revision overflow"))?;
        self.journal.push(JournalEvent {
            sequence: self.revision,
            kind,
            state: self.state(),
            session_receipt: None,
            settled_sessions: None,
        });
        if self.journal.len() > MAX_EVENTS {
            self.journal.remove(0);
            self.omitted_events = self
                .omitted_events
                .checked_add(1)
                .ok_or_else(|| invalid("journal counter overflow"))?;
        }
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        self.admission.validate()?;
        if self.admission.purpose == Purpose::Coordinator
            && (!matches!(
                self.phase,
                Phase::Reserved | Phase::RecoveryRequired | Phase::Closed
            ) || self.clock != ClockState::default())
        {
            return Err(invalid(
                "explicit coordinator custody cannot activate a timed clock",
            ));
        }
        bounded(&self.canonical_root, 8192)?;
        let root = std::path::Path::new(&self.canonical_root);
        // Do not touch the project here: an exact admission retry must survive its disappearance.
        if !root.is_absolute()
            || root.components().any(|part| {
                matches!(
                    part,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            })
            || root.components().collect::<std::path::PathBuf>().to_str()
                != Some(self.canonical_root.as_str())
        {
            return Err(invalid(
                "canonical project root must be absolute and normalized",
            ));
        }
        if self.id.is_nil()
            || self.runtime_owner.is_nil()
            || self.generation == 0
            || self.revision == 0
            || self.journal.is_empty()
            || self.journal.len() > MAX_EVENTS
            || self.sessions.len() > MAX_SESSIONS
            || self.journal.last().map(|event| event.sequence) != Some(self.revision)
            || self.omitted_events.checked_add(self.journal.len() as u64) != Some(self.revision)
            || (self.phase == Phase::Closed) != self.outcome.is_some()
            || (self.phase == Phase::Waiting && self.wait_reason.is_none())
            || (self.wait_reason.is_some() && !matches!(self.phase, Phase::Waiting | Phase::Paused))
            || self.clock.active_sample_ms > self.clock.worked_ms
            || (self.clock.uncertain
                && !matches!(self.phase, Phase::RecoveryRequired | Phase::Closed))
        {
            return Err(invalid("inconsistent run state"));
        }
        let mut receipt_ids = std::collections::BTreeSet::new();
        for (index, event) in self.journal.iter().enumerate() {
            if let Some((session, _)) = &event.session_receipt {
                if !receipt_ids.insert(session) {
                    return Err(invalid("duplicate retained session receipt"));
                }
            }
            if Some(event.sequence) != self.omitted_events.checked_add(index as u64 + 1) {
                return Err(invalid("journal sequence gap"));
            }
            validate_event(event, self)?;
            if let Some(prior) = index.checked_sub(1).map(|i| &self.journal[i]) {
                validate_progress(prior, event, self.admission.purpose)?;
            }
        }
        if self.journal.last().map(|event| &event.state) != Some(&self.state()) {
            return Err(invalid("latest journal facts disagree with run snapshot"));
        }
        if let Some(reason) = &self.wait_reason {
            reason.validate()?;
        }
        let mut lead = false;
        let mut workers = std::collections::BTreeSet::new();
        let mut lead_turns = std::collections::BTreeSet::new();
        for (session, role) in &self.sessions {
            bounded(session, 256)?;
            if session == &self.admission.conversation_session_id {
                return Err(invalid(
                    "run sessions cannot replace the conversation identity",
                ));
            }
            match role {
                SessionRole::Lead {} if lead => return Err(invalid("duplicate lead session")),
                SessionRole::Lead {} => lead = true,
                SessionRole::LeadTurn { turn_id } => {
                    if turn_id.is_nil() || !lead_turns.insert(turn_id) {
                        return Err(invalid("duplicate or invalid lead-turn identity"));
                    }
                }
                SessionRole::Worker { worker_id } => {
                    if worker_id.is_nil() || !workers.insert(worker_id) {
                        return Err(invalid("duplicate or invalid worker identity"));
                    }
                }
            }
        }
        let paused_before_launch = self.phase == Phase::Paused
            && self.admission.purpose == Purpose::Build
            && self.sessions.is_empty();
        if !(lead || paused_before_launch)
            && matches!(
                self.phase,
                Phase::Active | Phase::Waiting | Phase::Paused | Phase::WrappingUp
            )
        {
            return Err(invalid("launched phases require a lead session receipt"));
        }
        if self.omitted_events == 0 {
            let receipts: BTreeMap<_, _> = self
                .journal
                .iter()
                .filter_map(|event| event.session_receipt.clone())
                .collect();
            if receipts != self.sessions {
                return Err(invalid("session snapshot disagrees with retained receipts"));
            }
        }
        Ok(())
    }
}

/// A stale revision or generation always refuses mutation; it never releases project custody.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fence {
    pub id: Uuid,
    pub generation: u64,
    pub revision: u64,
}

/// Pure state transitions; production registration must reconcile native processes first.
#[derive(Clone, Debug)]
pub enum Change {
    /// Native caller observed an uncertain execution/settlement result; custody stays held.
    Hold {
        active_ms: u64,
    },
    /// Trusted owner reconciliation after every old writer was manually stopped.
    /// Charges the entire original ceiling; never restores uncertain spendable time.
    AbandonInterrupted {
        settled_sessions: Vec<String>,
    },
    Activate,
    Checkpoint {
        active_ms: u64,
    },
    Wait {
        active_ms: u64,
        reason: WaitReason,
    },
    Pause {
        active_ms: u64,
    },
    Resume,
    Wrap {
        active_ms: u64,
    },
    RecordSession {
        session_id: String,
        role: SessionRole,
    },
    /// Only for a caller that has actually settled all writers. This library cannot prove that.
    Close {
        active_ms: u64,
        outcome: Outcome,
        /// Exact recorded session set asserted settled by this generation's trusted native caller.
        settled_sessions: Vec<String>,
    },
}

fn apply(run: &mut Run, change: Change) -> Result<()> {
    let active = matches!(run.phase, Phase::Active | Phase::WrappingUp);
    let mut session_receipt = None;
    let mut settlement = None;
    let kind = match change {
        Change::Hold { active_ms }
            if !matches!(
                run.phase,
                Phase::Closed | Phase::RecoveryRequired | Phase::Paused
            ) =>
        {
            if active {
                run.clock.charge(active_ms)?;
                run.clock.uncertain = true;
            } else if active_ms != run.clock.active_sample_ms {
                return Err(invalid("inactive uncertain interval cannot be charged"));
            }
            run.generation = run
                .generation
                .checked_add(1)
                .ok_or_else(|| invalid("generation exhausted"))?;
            run.phase = Phase::RecoveryRequired;
            run.wait_reason = None;
            EventKind::RecoveryRequired
        }

        Change::AbandonInterrupted { settled_sessions }
            if run.phase == Phase::RecoveryRequired && run.admission.purpose == Purpose::Build =>
        {
            let asserted: std::collections::BTreeSet<_> = settled_sessions.iter().collect();
            if asserted.len() != settled_sessions.len() || asserted != run.sessions.keys().collect()
            {
                return Err(invalid("abandon requires every exact attributed session"));
            }
            run.generation = run
                .generation
                .checked_add(1)
                .ok_or_else(|| invalid("generation exhausted"))?;
            run.clock.worked_ms = run.clock.worked_ms.max(run.admission.limits.working_ms);
            run.clock.uncertain = true;
            run.phase = Phase::Closed;
            run.wait_reason = None;
            run.outcome = Some(Outcome::Abandoned);
            settlement = Some(settled_sessions);
            EventKind::BuildAbandoned
        }

        Change::Activate
            if run.phase == Phase::Reserved
                && run
                    .sessions
                    .values()
                    .any(|role| matches!(role, SessionRole::Lead {})) =>
        {
            run.phase = Phase::Active;
            EventKind::Activated
        }
        Change::Checkpoint { active_ms } if active => {
            run.clock.charge(active_ms)?;
            EventKind::Checkpoint
        }
        Change::Wait { active_ms, reason } if run.phase == Phase::Active => {
            reason.validate()?;
            run.clock.charge(active_ms)?;
            run.wait_reason = Some(reason);
            run.phase = Phase::Waiting;
            EventKind::Waiting
        }
        Change::Pause { active_ms }
            if active
                || run.phase == Phase::Waiting
                || run.phase == Phase::Reserved
                    && run.admission.purpose == Purpose::Build
                    && run.sessions.is_empty() =>
        {
            if active || run.phase == Phase::Reserved {
                run.clock.charge(active_ms)?;
            } else if active_ms != run.clock.active_sample_ms {
                return Err(invalid("waiting time cannot be charged"));
            }
            run.phase = Phase::Paused;
            EventKind::Paused
        }
        Change::Resume if run.phase == Phase::RecoveryRequired => {
            return Err(Error::UncertainClock);
        }
        Change::Resume if matches!(run.phase, Phase::Paused | Phase::Waiting) => {
            if run
                .wait_reason
                .as_ref()
                .is_some_and(WaitReason::requires_reconciliation)
            {
                return Err(Error::Phase);
            }
            run.generation = run
                .generation
                .checked_add(1)
                .ok_or_else(|| invalid("generation overflow"))?;
            run.clock.active_sample_ms = 0;
            run.wait_reason = None;
            run.phase = if run.admission.purpose == Purpose::Build && run.sessions.is_empty() {
                Phase::Reserved
            } else if run.wrap_requested || run.spendable_ms() <= run.admission.limits.wrap_ms {
                Phase::WrappingUp
            } else {
                Phase::Active
            };
            EventKind::Resumed
        }
        Change::Wrap { active_ms } if active || run.phase == Phase::Waiting => {
            if run
                .wait_reason
                .as_ref()
                .is_some_and(WaitReason::requires_reconciliation)
            {
                return Err(Error::Phase);
            }
            if active {
                run.clock.charge(active_ms)?;
            } else if active_ms != run.clock.active_sample_ms {
                return Err(invalid("waiting time cannot be charged"));
            }
            run.wait_reason = None;
            run.phase = Phase::WrappingUp;
            run.wrap_requested = true;
            EventKind::WrapRequested
        }
        Change::RecordSession { session_id, role }
            if matches!(run.phase, Phase::Reserved | Phase::Active)
                || run.phase == Phase::WrappingUp
                    && matches!(role, SessionRole::LeadTurn { .. }) =>
        {
            bounded(&session_id, 256)?;
            if run.sessions.contains_key(&session_id) || run.sessions.len() >= MAX_SESSIONS {
                return Err(invalid(
                    "session receipt already exists or capacity reached",
                ));
            }
            session_receipt = Some((session_id.clone(), role.clone()));
            run.sessions.insert(session_id, role);
            EventKind::SessionReceipt
        }
        Change::Close {
            active_ms,
            outcome,
            settled_sessions,
        } if !matches!(run.phase, Phase::Closed | Phase::RecoveryRequired) => {
            if active
                || run.phase == Phase::Reserved
                    && run.admission.purpose == Purpose::Build
                    && run.sessions.is_empty()
            {
                run.clock.charge(active_ms)?;
            } else if active_ms != run.clock.active_sample_ms {
                return Err(invalid("inactive time cannot be charged"));
            }
            let asserted: std::collections::BTreeSet<_> = settled_sessions.iter().collect();
            if asserted.len() != settled_sessions.len() || asserted != run.sessions.keys().collect()
            {
                return Err(invalid("close requires an exact settled-session assertion"));
            }
            settlement = Some(settled_sessions);
            run.phase = Phase::Closed;
            run.wait_reason = None;
            run.outcome = Some(outcome);
            EventKind::Closed
        }
        _ => return Err(Error::Phase),
    };
    // Accounting records actual observed overrun rather than hiding it by truncating samples.
    // A runtime deadline/watchdog is still required before registering execution.
    if run.spendable_ms() <= run.admission.limits.wrap_ms
        && matches!(
            run.phase,
            Phase::Active | Phase::Waiting | Phase::Paused | Phase::WrappingUp
        )
    {
        run.wrap_requested = true;
        if run.phase == Phase::Active {
            run.phase = Phase::WrappingUp;
        }
    }
    run.event(kind)?;
    let event = run.journal.last_mut().expect("event was just appended");
    event.session_receipt = session_receipt;
    event.settled_sessions = settlement;
    run.validate()
}

fn validate_event(event: &JournalEvent, run: &Run) -> Result<()> {
    let state = &event.state;
    let phase_ok = match event.kind {
        EventKind::Reserved => {
            event.sequence == 1
                && state.phase == Phase::Reserved
                && state.generation == 1
                && state.clock == ClockState::default()
                && !state.wrap_requested
        }
        EventKind::Activated | EventKind::Checkpoint => {
            matches!(state.phase, Phase::Active | Phase::WrappingUp)
        }
        EventKind::Resumed => {
            matches!(state.phase, Phase::Active | Phase::WrappingUp)
                || state.phase == Phase::Reserved && run.admission.purpose == Purpose::Build
        }
        EventKind::Waiting => state.phase == Phase::Waiting,
        EventKind::Paused | EventKind::PausedAdopted => state.phase == Phase::Paused,
        EventKind::WrapRequested => state.phase == Phase::WrappingUp && state.wrap_requested,
        EventKind::SessionReceipt => {
            matches!(state.phase, Phase::Reserved | Phase::Active)
                || state.phase == Phase::WrappingUp
                    && matches!(
                        &event.session_receipt,
                        Some((_, SessionRole::LeadTurn { .. }))
                    )
        }
        EventKind::RecoveryRequired => state.phase == Phase::RecoveryRequired,
        EventKind::Closed | EventKind::CoordinatorReconciled | EventKind::BuildAbandoned => {
            state.phase == Phase::Closed
        }
    };
    if !phase_ok
        || state.canonical_root != run.canonical_root
        || (event.sequence == 1 && event.kind != EventKind::Reserved)
        || state.generation > event.sequence
        || state.generation == 0
        || state.runtime_owner.is_nil()
        || (state.phase == Phase::Closed) != state.outcome.is_some()
        || (state.phase == Phase::Waiting && state.wait_reason.is_none())
        || (state.wait_reason.is_some() && !matches!(state.phase, Phase::Waiting | Phase::Paused))
        || (state.phase == Phase::Active
            && (state.wrap_requested
                || run
                    .admission
                    .limits
                    .working_ms
                    .saturating_sub(state.clock.worked_ms)
                    <= run.admission.limits.wrap_ms))
        || state.clock.active_sample_ms > state.clock.worked_ms
        || (state.clock.uncertain
            && !matches!(state.phase, Phase::RecoveryRequired | Phase::Closed))
        || (event.kind == EventKind::SessionReceipt) != event.session_receipt.is_some()
        || matches!(
            event.kind,
            EventKind::Closed | EventKind::CoordinatorReconciled | EventKind::BuildAbandoned
        ) != event.settled_sessions.is_some()
        || (event.kind == EventKind::BuildAbandoned
            && (run.admission.purpose != Purpose::Build
                || state.outcome != Some(Outcome::Abandoned)
                || state.clock.worked_ms < run.admission.limits.working_ms
                || !state.clock.uncertain))
        || (event.kind == EventKind::CoordinatorReconciled
            && (run.admission.purpose != Purpose::Coordinator
                || state.outcome != Some(Outcome::Abandoned)
                || state.clock != ClockState::default()))
    {
        return Err(invalid("inconsistent journal event facts"));
    }
    if let Some(reason) = &state.wait_reason {
        reason.validate()?;
    }
    if let Some((session, role)) = &event.session_receipt {
        if run.sessions.get(session) != Some(role) {
            return Err(invalid("unknown session receipt"));
        }
    }
    if let Some(sessions) = &event.settled_sessions {
        let asserted: std::collections::BTreeSet<_> = sessions.iter().collect();
        if asserted.len() != sessions.len() || asserted != run.sessions.keys().collect() {
            return Err(invalid("invalid close settlement assertion"));
        }
    }
    Ok(())
}

fn validate_progress(prior: &JournalEvent, next: &JournalEvent, purpose: Purpose) -> Result<()> {
    let before = &prior.state;
    let after = &next.state;
    let generation_change = matches!(
        next.kind,
        EventKind::Resumed
            | EventKind::RecoveryRequired
            | EventKind::PausedAdopted
            | EventKind::CoordinatorReconciled
            | EventKind::BuildAbandoned
    );
    let from_ok = match next.kind {
        EventKind::Reserved => false,
        EventKind::Activated => before.phase == Phase::Reserved,
        EventKind::Checkpoint => matches!(before.phase, Phase::Active | Phase::WrappingUp),
        EventKind::Waiting => before.phase == Phase::Active,
        EventKind::Paused => {
            matches!(
                before.phase,
                Phase::Active | Phase::WrappingUp | Phase::Waiting
            ) || before.phase == Phase::Reserved && purpose == Purpose::Build
        }
        EventKind::WrapRequested => matches!(
            before.phase,
            Phase::Active | Phase::WrappingUp | Phase::Waiting
        ),
        EventKind::Resumed => matches!(before.phase, Phase::Paused | Phase::Waiting),
        EventKind::SessionReceipt => {
            matches!(before.phase, Phase::Reserved | Phase::Active)
                || before.phase == Phase::WrappingUp
                    && matches!(
                        &next.session_receipt,
                        Some((_, SessionRole::LeadTurn { .. }))
                    )
        }
        EventKind::RecoveryRequired => matches!(
            before.phase,
            Phase::Reserved | Phase::Active | Phase::Waiting | Phase::WrappingUp
        ),
        EventKind::PausedAdopted => before.phase == Phase::Paused,
        EventKind::Closed => !matches!(before.phase, Phase::Closed | Phase::RecoveryRequired),
        EventKind::CoordinatorReconciled => before.phase != Phase::Closed,
        EventKind::BuildAbandoned => before.phase == Phase::RecoveryRequired,
    };
    let charged = (matches!(before.phase, Phase::Active | Phase::WrappingUp)
        || before.phase == Phase::Reserved
            && purpose == Purpose::Build
            && matches!(next.kind, EventKind::Paused | EventKind::Closed))
        && matches!(
            next.kind,
            EventKind::Checkpoint
                | EventKind::RecoveryRequired
                | EventKind::Waiting
                | EventKind::Paused
                | EventKind::WrapRequested
                | EventKind::Closed
        );
    let clock_ok = if next.kind == EventKind::BuildAbandoned {
        after.clock.worked_ms >= before.clock.worked_ms
            && after.clock.active_sample_ms == before.clock.active_sample_ms
    } else if charged {
        after
            .clock
            .active_sample_ms
            .checked_sub(before.clock.active_sample_ms)
            == after.clock.worked_ms.checked_sub(before.clock.worked_ms)
    } else {
        after.clock.worked_ms == before.clock.worked_ms
            && after.clock.active_sample_ms
                == if matches!(next.kind, EventKind::Resumed | EventKind::PausedAdopted) {
                    0
                } else {
                    before.clock.active_sample_ms
                }
    };
    let owner_ok = if matches!(
        next.kind,
        EventKind::CoordinatorReconciled | EventKind::BuildAbandoned
    ) {
        true // An explicit owner assertion may settle this runtime or a prior runtime.
    } else if next.kind == EventKind::PausedAdopted {
        before.runtime_owner != after.runtime_owner
    } else {
        before.runtime_owner == after.runtime_owner
    };
    let blockers_ok = match next.kind {
        EventKind::Paused | EventKind::PausedAdopted => before.wait_reason == after.wait_reason,
        EventKind::Resumed | EventKind::WrapRequested => !before
            .wait_reason
            .as_ref()
            .is_some_and(WaitReason::requires_reconciliation),
        _ => true,
    };
    let uncertainty_ok = after.clock.uncertain
        == (before.clock.uncertain
            || next.kind == EventKind::BuildAbandoned
            || (next.kind == EventKind::RecoveryRequired
                && matches!(before.phase, Phase::Active | Phase::WrappingUp)));
    if !from_ok
        || !uncertainty_ok
        || !clock_ok
        || !owner_ok
        || !blockers_ok
        || after.clock.worked_ms < before.clock.worked_ms
        || (before.wrap_requested && !after.wrap_requested)
        || if generation_change {
            before.generation.checked_add(1) != Some(after.generation)
        } else {
            before.generation != after.generation
                || before.runtime_owner != after.runtime_owner
                || after.clock.active_sample_ms < before.clock.active_sample_ms
        }
    {
        return Err(invalid("impossible retained journal transition"));
    }
    Ok(())
}

fn invalid(message: &str) -> Error {
    Error::Invalid(message.to_owned())
}
fn bounded(value: &str, max: usize) -> Result<()> {
    if value.is_empty() || value.len() > max || value.contains('\0') {
        return Err(invalid("empty, oversized or invalid text"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
