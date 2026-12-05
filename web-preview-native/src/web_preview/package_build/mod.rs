//! Explicit owner-approved package builds. The router owns authority; this
//! registry retains lifecycle evidence and bounded, immutable output captures.
pub(crate) mod exact_source;
mod plan;
mod process;

use std::{
    collections::HashMap,
    fs::File,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use cadre_fs::FsRequester;
use cadre_protocol::generated::PluginContextRef;
use serde_json::{json, Value};

use super::Capture;
pub(super) use plan::Plan;
pub(super) use process::run;

pub(super) const QUOTE_TTL: Duration = Duration::from_secs(60);
pub(super) const BUILD_TIMEOUT: Duration = Duration::from_secs(300);
const LEASE: Duration = Duration::from_secs(30);
const TERMINAL_TTL: Duration = Duration::from_secs(60);

pub(super) struct Quote {
    pub id: String,
    pub plan: Plan,
    pub exact_commit: Option<String>,
    pub root: Arc<File>,
    pub workspace: String,
    pub context: PluginContextRef,
    pub instance: String,
    pub requester: FsRequester,
    pub generation: u64,
    pub created: Instant,
    pub cancelled: Arc<AtomicBool>,
}
impl Quote {
    pub fn review(&self) -> Value {
        let mut quote = json!({"token":self.id,"project":self.workspace,"plan":self.plan.review(),"expiresInSeconds":QUOTE_TTL.as_secs()});
        if let Some(commit) = &self.exact_commit {
            quote["exactSource"] = json!(commit);
        }
        quote
    }
    pub fn matches(&self, context: &PluginContextRef, instance: &str, generation: u64) -> bool {
        self.context == *context && self.instance == instance && self.generation == generation
    }
}

pub(super) struct Job {
    pub quote: Arc<Quote>,
    pub output: Arc<Mutex<process::Output>>,
    pub progress: Mutex<Progress>,
    pub exit_observed: Arc<AtomicBool>,
    pub resources: Mutex<Option<Resources>>,
}
pub(super) struct Resources {
    pub _permit: tokio::sync::OwnedSemaphorePermit,
    pub fence: Option<crate::WorktreeGuard>,
}
pub(super) struct Progress {
    pub state: &'static str,
    pub error: Option<String>,
    pub exit_code: Option<i32>,
    pub capture: Option<Capture>,
    pub finished: Option<Instant>,
    pub published_run: Option<String>,
    pub publication: Option<String>,
    last_seen: Instant,
}
impl Job {
    pub fn new(quote: Quote, permit: tokio::sync::OwnedSemaphorePermit) -> Self {
        Self {
            quote: Arc::new(quote),
            output: Arc::default(),
            exit_observed: Arc::new(AtomicBool::new(true)),
            resources: Mutex::new(Some(Resources {
                _permit: permit,
                fence: None,
            })),
            progress: Mutex::new(Progress {
                state: "starting",
                error: None,
                exit_code: None,
                capture: None,
                finished: None,
                published_run: None,
                publication: None,
                last_seen: Instant::now(),
            }),
        }
    }
    pub fn cancel(&self) {
        let mut progress = self.progress.lock().unwrap();
        self.quote.cancelled.store(true, Ordering::SeqCst);
        if progress.finished.is_some() {
            progress.capture.take();
            progress.state = "cancelled";
        }
    }
    pub fn release_observed(&self) {
        if self.exit_observed.load(Ordering::SeqCst) {
            self.resources.lock().unwrap().take();
        }
    }
    pub fn cancelled(&self) -> bool {
        self.cancelled_with(&self.progress.lock().unwrap())
    }
    pub fn cancelled_with(&self, progress: &Progress) -> bool {
        self.quote.cancelled.load(Ordering::SeqCst) || progress.last_seen.elapsed() > LEASE
    }
    pub fn snapshot(&self) -> Value {
        let mut progress = self.progress.lock().unwrap();
        progress.last_seen = Instant::now();
        json!({"id":self.quote.id,"state":progress.state,"error":progress.error,
            "exitCode":progress.exit_code,"capture":progress.capture.as_ref().map(Capture::info),
            "output":self.output.lock().unwrap().snapshot()})
    }
    pub fn finish(
        &self,
        state: &'static str,
        error: Option<String>,
        exit_code: Option<i32>,
        capture: Option<Capture>,
    ) {
        let mut progress = self.progress.lock().unwrap();
        let cancelled = self.cancelled_with(&progress);
        progress.state = if cancelled { "cancelled" } else { state };
        progress.error = if cancelled {
            Some("The build was cancelled. The current preview was kept; no automatic retry was made.".into())
        } else {
            error
        };
        progress.exit_code = exit_code;
        progress.capture = if cancelled { None } else { capture };
        progress.finished = Some(Instant::now());
    }
}

#[derive(Default)]
pub(super) struct Registry {
    pub quotes: HashMap<String, Quote>,
    pub jobs: HashMap<String, Arc<Job>>,
}
impl Registry {
    pub fn prune(&mut self) {
        self.quotes.retain(|_, quote| {
            let keep =
                quote.created.elapsed() <= QUOTE_TTL && !quote.cancelled.load(Ordering::SeqCst);
            if !keep {
                quote.cancelled.store(true, Ordering::SeqCst);
            }
            keep
        });
        self.jobs.retain(|_, job| {
            let progress = job.progress.lock().unwrap();
            progress
                .finished
                .is_none_or(|at| at.elapsed() <= TERMINAL_TTL)
        });
    }
    pub fn cancel_connection(&mut self, connection: Option<&str>) {
        self.quotes.retain(|_, quote| {
            let matches = connection
                .is_none_or(|id| crate::same_connection(&quote.requester.connection_id, id));
            if matches {
                quote.cancelled.store(true, Ordering::SeqCst);
            }
            !matches
        });
        for job in self.jobs.values() {
            if connection
                .is_none_or(|id| crate::same_connection(&job.quote.requester.connection_id, id))
            {
                job.cancel();
            }
        }
    }
}
