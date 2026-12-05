//! Source preparation is a bounded read, independent of an import's progress.
use super::*;
use std::time::Duration;

pub(crate) const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRequest {
    pub stage: String,
    pub started_at: u64,
    pub elapsed_ms: Option<u64>,
    pub error_code: Option<String>,
    #[serde(default)]
    pub attempt: u8,
}

pub(crate) fn is_snapshot_request(method: &str, path: &str) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    matches!(method, "GET" | "POST")
        && path
            .strip_prefix("/games/")
            .and_then(|rest| rest.strip_suffix("/source"))
            .is_some_and(|game| !game.is_empty() && !game.contains('/'))
}

impl Router {
    pub(super) async fn source_api(
        &self,
        dir: &Path,
        state: &mut State,
        method: &'static str,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let metadata = path.contains("metadataOnly=true")
            || body.as_ref().is_some_and(|b| b["metadataOnly"] == true);
        state.source_request = Some(SourceRequest {
            stage: if metadata { "metadata" } else { "snapshot" }.into(),
            started_at: progress::now_ms(),
            elapsed_ms: None,
            error_code: None,
            attempt: 1,
        });
        save(&dir.join("state.json"), state)?;
        let start = tokio::time::Instant::now();
        for attempt in 1..=3 {
            let request = state.source_request.as_mut().unwrap();
            request.attempt = attempt;
            request.elapsed_ms = None;
            save(&dir.join("state.json"), state)?;
            let result = self
                .api(&state.server, method, path, body.clone(), true)
                .await;
            let request = state.source_request.as_mut().unwrap();
            request.elapsed_ms = Some(start.elapsed().as_millis().try_into().unwrap_or(u64::MAX));
            request.error_code = result.as_ref().err().map(|error| error.code.clone());
            save(&dir.join("state.json"), state)?;
            if attempt == 3
                || !result.as_ref().err().is_some_and(|e| {
                    matches!(
                        e.code.as_str(),
                        "NETWORK" | "SOURCE_TIMEOUT" | "source_repository_unavailable"
                    )
                })
            {
                return result;
            }
            state.log.push(format!(
                "读取云端{}失败，正在重试（{}/3）；沿用本轮任务与已冻结文件。",
                if metadata { "元信息" } else { "源码" },
                attempt + 1
            ));
            save(&dir.join("state.json"), state)?;
            tokio::time::sleep(Duration::from_secs(u64::from(attempt) * 2)).await;
        }
        unreachable!()
    }
}
