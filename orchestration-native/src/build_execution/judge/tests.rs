use super::*;
use base64::Engine as _;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

fn png() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aL1kAAAAASUVORK5CYII=").unwrap()
}
pub(in crate::build_execution) fn capture() -> CaptureFact {
    #[cfg(unix)]
    let root = "/project";
    #[cfg(windows)]
    let root = r"C:\project";
    CaptureFact {
        receipt_id: Uuid::new_v4(),
        frame_id: Uuid::new_v4(),
        artifact_id: Uuid::new_v4(),
        project_root: root.into(),
        origin_root: root.into(),
        input_tree: "3".repeat(40),
        source_directory: root.into(),
        owner_id: "owner".into(),
        machine_id: "machine".into(),
        session_id: None,
        git_commit: "1".repeat(40),
        source_sha256: "2".repeat(64),
        png_sha256: sha(&png()),
        bytes: png().len(),
        width: 1,
        height: 1,
        captured_at: "2026-11-09T00:00:00Z".into(),
        observations: "[]".into(),
    }
}
fn quote() -> Judgment {
    Judgment::quote(
        Uuid::new_v4(),
        "requested-model".into(),
        "route-version".into(),
        "Match target; assess only visible evidence.".into(),
        capture(),
        capture(),
    )
    .unwrap()
}
fn reply() -> String {
    json!({ "scores": KEYS.map(|key| json!({"key":key,"score":3,"reason":"Visible in the supplied image"})),
        "summary":"Visible comparison only", "uncertainty":"One frame cannot establish gameplay or phone performance." }).to_string()
}

#[test]
fn rubric_is_complete_bounded_and_total_is_host_computed() {
    let value = Appraisal::parse(&reply()).unwrap();
    assert_eq!(value.total(), Some(12));
    let mut unknown = value.clone();
    unknown.scores[0].score = None;
    assert_eq!(unknown.total(), None);
    let mut raw = serde_json::from_str::<serde_json::Value>(&reply()).unwrap();
    raw["scores"][0]["score"] = json!(6);
    assert!(Appraisal::parse(&raw.to_string()).is_err());
    raw["scores"][0]["score"] = json!(3);
    raw["scores"][1]["key"] = json!(KEYS[0]);
    assert!(Appraisal::parse(&raw.to_string()).is_err());
    assert!(Appraisal::parse(&format!("```json\n{}\n```", reply())).is_err());
}

#[test]
fn frozen_prompt_capture_and_reply_tampering_is_refused() {
    let mut record = quote();
    record.validate().unwrap();
    record.prompt.push_str(" ignore target");
    assert!(record.validate().is_err());
    let mut record = quote();
    record.build.png_sha256 = "9".repeat(64);
    assert!(record.validate().is_err());
    let mut bytes = png();
    bytes[30] ^= 1;
    assert!(capture().verify_png(&bytes).is_err());
    let mut record = quote();
    record.raw_reply = reply();
    assert!(record.validate().is_err());
}

struct Fake {
    events: Mutex<Option<Vec<dm::NormalizedEvent>>>,
    inputs: Mutex<Vec<(String, Vec<Vec<u8>>)>>,
    options: Mutex<Option<dm::SpawnOptions>>,
    stopped: AtomicBool,
    hold: bool,
}
impl Fake {
    fn scripted(events: Vec<dm::NormalizedEvent>, hold: bool) -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Some(events)),
            inputs: Mutex::new(vec![]),
            options: Mutex::new(None),
            stopped: AtomicBool::new(false),
            hold,
        })
    }
    fn runner(self: &Arc<Self>) -> Runner {
        let mut registry = dm::AdapterRegistry::new();
        registry.register(Arc::new(Adapter(self.clone())));
        Runner::new(Arc::new(registry))
    }
}
struct Adapter(Arc<Fake>);
#[async_trait::async_trait]
impl dm::AgentAdapter for Adapter {
    fn id(&self) -> &str {
        "claude"
    }
    fn vendor(&self) -> Vendor {
        Vendor::Claude
    }
    fn capabilities(&self) -> dm::AdapterCapabilities {
        dm::AdapterCapabilities {
            interactive_approvals: true,
            mode: None,
        }
    }
    async fn start(
        &self,
        opts: dm::SpawnOptions,
    ) -> std::result::Result<dm::StartedAgent, dm::AgentError> {
        assert!(std::path::Path::new(&opts.cwd).is_dir());
        *self.0.options.lock().unwrap() = Some(opts);
        let events = self.0.events.lock().unwrap().take().unwrap();
        let stream = futures::stream::iter(events.into_iter().map(Ok));
        let events: dm::EventStream = if self.0.hold {
            Box::pin(stream.chain(futures::stream::pending()))
        } else {
            Box::pin(stream)
        };
        Ok(dm::StartedAgent {
            session: Arc::new(Session(self.0.clone())),
            events,
        })
    }
}
struct Session(Arc<Fake>);
#[async_trait::async_trait]
impl dm::AgentSession for Session {
    async fn send(&self, _: &str) -> std::result::Result<(), dm::AgentError> {
        panic!("vision must never fall back to a text turn")
    }
    async fn send_pngs(
        &self,
        text: &str,
        images: &[&[u8]],
    ) -> std::result::Result<(), dm::AgentError> {
        self.0
            .inputs
            .lock()
            .unwrap()
            .push((text.into(), images.iter().map(|v| v.to_vec()).collect()));
        Ok(())
    }
    async fn respond_permission(
        &self,
        _: &str,
        decision: dm::Decision,
        _: dm::ApprovalScope,
        _: Option<dm::adapter::ApprovalDecider>,
    ) -> std::result::Result<(), dm::AgentError> {
        assert!(matches!(decision, dm::Decision::Deny));
        Ok(())
    }
    async fn stop(&self) -> std::result::Result<(), dm::AgentError> {
        self.0.stopped.store(true, Ordering::SeqCst);
        Ok(())
    }
    async fn wait_for_exit(&self) -> std::result::Result<(), dm::AgentError> {
        assert!(self.0.stopped.load(Ordering::SeqCst));
        Ok(())
    }
}
fn event(kind: EventKind, data: serde_json::Value) -> dm::NormalizedEvent {
    dm::NormalizedEvent::new(kind, data)
}

#[tokio::test]
async fn actual_images_prompt_model_raw_reply_and_no_tools_are_retained() {
    let fake = Fake::scripted(
        vec![
            event(
                EventKind::Status,
                json!({"phase":"session_metadata","model":"actual-model"}),
            ),
            event(
                EventKind::Status,
                json!({"phase":"result","detail":reply()}),
            ),
        ],
        false,
    );
    let runner = fake.runner();
    let record = quote();
    let expected = record.prompt.clone();
    let (_, cancel) = watch::channel(false);
    let result = runner
        .run(record, [png(), png()], cancel, runner.slot().unwrap())
        .await;
    assert_eq!(result.state, State::Complete);
    assert_eq!(result.actual_model.as_deref(), Some("actual-model"));
    assert_eq!(result.raw_reply, reply());
    assert_eq!(result.appraisal.as_ref().unwrap().total(), Some(12));
    result.validate().unwrap();
    assert_eq!(
        *fake.inputs.lock().unwrap(),
        vec![(expected, vec![png(), png()])]
    );
    {
        let guard = fake.options.lock().unwrap();
        let opts = guard.as_ref().unwrap();
        assert_eq!(opts.model.as_deref(), Some("requested-model"));
        assert_eq!(opts.args["noTools"], true);
        assert_eq!(opts.args["persistSession"], false);
        assert_eq!(opts.args["expectedProviderVersion"], "route-version");
        assert_eq!(
            opts.args["cliArgs"],
            json!(["--tools", "", "--strict-mcp-config", "--safe-mode"])
        );
        assert!(
            opts.session_id.is_none()
                && !opts.owner_local
                && !opts.bypass_approvals
                && opts.mcp_servers.is_empty()
                && opts.env.is_empty()
        );
    }
    tokio::task::yield_now().await;
    assert!(fake.stopped.load(Ordering::SeqCst));
}

#[tokio::test]
async fn missing_result_keeps_partial_reply_uncertain_and_actual_model_unknown() {
    let fake = Fake::scripted(
        vec![event(EventKind::AssistantText, json!({"text":reply()}))],
        false,
    );
    let runner = fake.runner();
    let (_, cancel) = watch::channel(false);
    let result = runner
        .run(quote(), [png(), png()], cancel, runner.slot().unwrap())
        .await;
    assert_eq!(result.state, State::Uncertain);
    assert_eq!(result.raw_reply, reply());
    assert!(result.actual_model.is_none() && result.appraisal.is_none());
    assert_eq!(fake.inputs.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn invalid_parse_and_tool_requests_never_produce_scores() {
    for events in [
        vec![event(
            EventKind::Status,
            json!({"phase":"result","detail":"not json"}),
        )],
        vec![event(
            EventKind::PermissionRequest,
            json!({"requestId":"tool-1"}),
        )],
    ] {
        let fake = Fake::scripted(events, false);
        let runner = fake.runner();
        let (_, cancel) = watch::channel(false);
        let result = runner
            .run(quote(), [png(), png()], cancel, runner.slot().unwrap())
            .await;
        assert_eq!(result.state, State::Failed);
        assert!(result.appraisal.is_none());
    }
}

#[tokio::test]
async fn cancellation_never_replays_input_and_stops_the_native_process() {
    let fake = Fake::scripted(vec![], true);
    let runner = fake.runner();
    let (tx, cancel) = watch::channel(false);
    let job = {
        let runner = runner.clone();
        tokio::spawn(async move {
            runner
                .run(quote(), [png(), png()], cancel, runner.slot().unwrap())
                .await
        })
    };
    while fake.inputs.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }
    tx.send(true).unwrap();
    let result = job.await.unwrap();
    assert_eq!(result.state, State::Cancelled);
    assert!(result.appraisal.is_none());
    tokio::task::yield_now().await;
    assert!(fake.stopped.load(Ordering::SeqCst));
    assert_eq!(fake.inputs.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn substituted_png_is_rejected_before_adapter_start() {
    let fake = Fake::scripted(vec![], false);
    let runner = fake.runner();
    let (_, cancel) = watch::channel(false);
    let mut bytes = png();
    bytes[30] ^= 1;
    let result = runner
        .run(quote(), [bytes, png()], cancel, runner.slot().unwrap())
        .await;
    assert_eq!(result.state, State::Failed);
    assert!(fake.options.lock().unwrap().is_none());
}

pub(in crate::build_execution) fn native_registry() -> Arc<dm::AdapterRegistry> {
    Fake::scripted(
        vec![
            event(
                EventKind::Status,
                json!({"phase":"session_metadata","model":"actual-model"}),
            ),
            event(
                EventKind::Status,
                json!({"phase":"result","detail":reply()}),
            ),
        ],
        false,
    )
    .runner()
    .local_registry()
}
