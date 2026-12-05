use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenScope {
    pub project_root: String,
    pub owner_id: String,
    pub machine_id: String,
    pub session_id: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenExactBuild {
    pub requested_root: String,
    pub checkout_head: String,
    pub input_tree: String,
    pub output_revision: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenSource {
    pub artifact_id: Uuid,
    pub origin_root: String,
    pub exact_build: Option<HiddenExactBuild>,
    pub revision: String,
    /// Only populated by a native exact-revision build handoff. A clean HEAD
    /// alone cannot establish which source produced an ignored export directory.
    pub git_commit: Option<String>,
    pub observed_head: Option<String>,
    /// Canonical absolute directory actually captured, including a worker worktree.
    pub directory: String,
    pub entry: String,
    pub files: usize,
    pub bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenFrame {
    pub id: Uuid,
    pub sha256: String,
    pub bytes: usize,
    pub width: u32,
    pub height: u32,
    pub captured_at: u64,
    pub action_index: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenReceipt {
    pub id: Uuid,
    pub scope: HiddenScope,
    pub source: HiddenSource,
    /// queued/running/completed/failed/cancelled/interrupted
    pub state: String,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    pub frames: Vec<HiddenFrame>,
    pub latest_frame: Option<Uuid>,
    pub actions: Vec<Value>,
    pub observations: Vec<Value>,
    pub report: Option<Value>,
    pub error: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Program {
    pub opening_ms: u64,
    pub play_ms: u64,
    pub start_ms: u64,
    pub long_ms: u64,
    pub settle_ms: u64,
    pub sample_ms: u64,
    pub seed: u32,
}
impl Default for Program {
    fn default() -> Self {
        Self {
            opening_ms: 15_000,
            play_ms: 30_000,
            start_ms: 15_000,
            long_ms: 90_000,
            settle_ms: 1_500,
            sample_ms: 1_000,
            seed: 7,
        }
    }
}
impl Program {
    pub fn validate(&self) -> Result<(), String> {
        if !(1_000..=15_000).contains(&self.opening_ms)
            || !(1_000..=30_000).contains(&self.play_ms)
            || !(1_000..=15_000).contains(&self.start_ms)
            || !(1_000..=90_000).contains(&self.long_ms)
            || !(0..=1_500).contains(&self.settle_ms)
            || self.sample_ms != 1_000
        {
            return Err("Choose bounded phases: opening 1–15s, play 1–30s, starts 1–15s, long play 1–90s, settle 0–1.5s, samples 1s.".into());
        }
        Ok(())
    }
    pub fn ceiling_ms(&self) -> u64 {
        self.opening_ms
            + self.play_ms
            + 4 * self.start_ms
            + self.long_ms
            + 7 * self.settle_ms
            + 45_000
    }
}
