//! Download capabilities: opaque, short-lived, and bound to the caller that minted them.
//!
//! The service reports **facts** about a file it has open — structured store coordinates, a
//! filename, a mime and an `fstat` length — and this table turns them into a 32-hex token. Nothing
//! here stores a path: redemption hands the coordinates back to the service, which resolves them
//! against its own workspace root. A token is checked against the connection, session, plugin
//! instance and service run it was minted for, so a leaked token spends nowhere else.
//!
//! Deliberately not single-use: `getProject` mints one per version and a canvas re-render would
//! otherwise cost a round trip per thumbnail. Re-minting the same file for the same caller reuses
//! the live token instead of growing the table.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::{StudioError, StudioResult};

pub const TOKEN_TTL_MS: i64 = 5 * 60 * 1000;
pub const MAX_TOKENS_PER_CALLER: usize = 512;
pub const MAX_TOKENS_TOTAL: usize = 4096;

/// What the service says about a file it has open. `target` is opaque here.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceFacts {
    pub target: serde_json::Value,
    pub filename: String,
    pub mime: String,
    pub byte_length: u64,
}

/// Who is asking. Every field is compared at redemption.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenCaller {
    pub connection_id: String,
    pub session_id: Option<String>,
    pub workspace: String,
    pub plugin_id: String,
    pub contribution_id: String,
    pub instance_id: Option<String>,
    pub service_epoch: u64,
}

#[derive(Clone, Debug)]
pub struct DownloadRecord {
    pub workspace: String,
    pub target: serde_json::Value,
    pub filename: String,
    pub mime: String,
    pub byte_length: u64,
    expires_at_ms: i64,
    caller: TokenCaller,
}

/// What the client receives: the token and the facts it may check the bytes against.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DownloadToken {
    pub token: String,
    pub filename: String,
    pub mime: String,
    pub byte_length: u64,
    pub expires_at: String,
}

pub struct DownloadTokens {
    records: Mutex<HashMap<String, DownloadRecord>>,
    ttl_ms: i64,
    max_per_caller: usize,
    max_total: usize,
}

impl std::fmt::Debug for DownloadTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DownloadTokens")
            .field("live", &self.live())
            .finish()
    }
}

impl Default for DownloadTokens {
    fn default() -> Self {
        Self::with_limits(TOKEN_TTL_MS, MAX_TOKENS_PER_CALLER, MAX_TOKENS_TOTAL)
    }
}

fn unknown() -> StudioError {
    // A forged, expired and foreign token all answer the same way.
    StudioError::recoverable("DOWNLOAD_INVALID", "Download token is invalid or expired.")
}

/// `cleanName`, as the service spells it: no path or header characters, at most 120 chars.
#[must_use]
pub fn clean_name(value: &str) -> String {
    let kept: String = value
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '"' | '\\' | '/') {
                '-'
            } else {
                c
            }
        })
        .filter(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | ' ' | '-'))
        .take(120)
        .collect();
    if kept.is_empty() {
        "asset-download".to_string()
    } else {
        kept
    }
}

impl DownloadTokens {
    #[must_use]
    pub fn with_limits(ttl_ms: i64, max_per_caller: usize, max_total: usize) -> Self {
        Self {
            records: Mutex::new(HashMap::new()),
            ttl_ms,
            max_per_caller: max_per_caller.max(1),
            max_total: max_total.max(1),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, DownloadRecord>> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Mint (or reuse) a capability for `facts`, refusing anything past `max_bytes`.
    pub fn issue(
        &self,
        caller: &TokenCaller,
        workspace: &str,
        facts: &ServiceFacts,
        max_bytes: u64,
        now_ms: i64,
    ) -> StudioResult<DownloadToken> {
        if facts.byte_length > max_bytes {
            return Err(StudioError::recoverable(
                "DOWNLOAD_INVALID",
                "Download is unavailable.",
            ));
        }
        let filename = clean_name(&facts.filename);
        let expires_at_ms = now_ms + self.ttl_ms;
        let mut records = self.lock();
        records.retain(|_, r| r.expires_at_ms > now_ms);
        let existing = records
            .iter_mut()
            .find(|(_, r)| {
                r.caller == *caller && r.workspace == workspace && r.target == facts.target
            })
            .map(|(token, r)| {
                r.byte_length = facts.byte_length;
                r.filename = filename.clone();
                r.mime = facts.mime.clone();
                r.expires_at_ms = expires_at_ms;
                token.clone()
            });
        let token = existing.unwrap_or_else(|| {
            let token = uuid::Uuid::new_v4().simple().to_string();
            records.insert(
                token.clone(),
                DownloadRecord {
                    workspace: workspace.to_string(),
                    target: facts.target.clone(),
                    filename: filename.clone(),
                    mime: facts.mime.clone(),
                    byte_length: facts.byte_length,
                    expires_at_ms,
                    caller: caller.clone(),
                },
            );
            evict(&mut records, caller, self.max_per_caller, self.max_total);
            token
        });
        Ok(DownloadToken {
            token,
            filename,
            mime: facts.mime.clone(),
            byte_length: facts.byte_length,
            expires_at: iso_from_ms(expires_at_ms),
        })
    }

    /// Look one up for `caller`. Shape, expiry and ownership are all checked here.
    pub fn redeem(
        &self,
        token: &str,
        caller: &TokenCaller,
        now_ms: i64,
    ) -> StudioResult<DownloadRecord> {
        if token.len() != 32
            || !token
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err(unknown());
        }
        let mut records = self.lock();
        let Some(record) = records.get(token) else {
            return Err(unknown());
        };
        if record.expires_at_ms <= now_ms {
            records.remove(token);
            return Err(unknown());
        }
        if record.caller != *caller {
            return Err(unknown());
        }
        Ok(record.clone())
    }

    /// Drop what has expired; report how many went.
    pub fn sweep(&self, now_ms: i64) -> usize {
        let mut records = self.lock();
        let before = records.len();
        records.retain(|_, r| r.expires_at_ms > now_ms);
        before - records.len()
    }

    pub fn drop_connection(&self, connection_id: &str) {
        self.lock()
            .retain(|_, r| r.caller.connection_id != connection_id);
    }

    pub fn revoke_all(&self) {
        self.lock().clear();
    }

    #[must_use]
    pub fn live(&self) -> usize {
        self.lock().len()
    }
}

/// Hold the caps, dropping the earliest-expiring (least recently re-minted) record first.
fn evict(
    records: &mut HashMap<String, DownloadRecord>,
    caller: &TokenCaller,
    per_caller: usize,
    total: usize,
) {
    let same = |r: &DownloadRecord| {
        r.caller.connection_id == caller.connection_id
            && r.caller.session_id == caller.session_id
            && r.caller.workspace == caller.workspace
    };
    let oldest = |records: &HashMap<String, DownloadRecord>, mine: bool| {
        records
            .iter()
            .filter(|(_, r)| !mine || same(r))
            .min_by_key(|(token, r)| (r.expires_at_ms, (*token).clone()))
            .map(|(token, _)| token.clone())
    };
    while records.values().filter(|r| same(r)).count() > per_caller {
        match oldest(records, true) {
            Some(token) => records.remove(&token),
            None => break,
        };
    }
    while records.len() > total {
        match oldest(records, false) {
            Some(token) => records.remove(&token),
            None => break,
        };
    }
}

#[must_use]
pub fn iso_from_ms(ms: i64) -> String {
    use cadre_daemon_support::timestamps::{format_utc_millis, from_epoch_millis};

    format_utc_millis(from_epoch_millis(ms).unwrap_or_else(time::UtcDateTime::now))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(connection: &str) -> TokenCaller {
        TokenCaller {
            connection_id: connection.into(),
            session_id: Some("s1".into()),
            workspace: "/ws".into(),
            plugin_id: "cadre.asset-studio".into(),
            contribution_id: "cadre.asset-studio.editor".into(),
            instance_id: Some("tab".into()),
            service_epoch: 1,
        }
    }

    fn facts(version: &str) -> ServiceFacts {
        ServiceFacts {
            target: serde_json::json!({ "kind": "version", "projectId": "p", "versionId": version }),
            filename: format!("{version}.png"),
            mime: "image/png".into(),
            byte_length: 10,
        }
    }

    #[test]
    fn a_token_round_trips_for_its_caller_only_until_it_expires() {
        let tokens = DownloadTokens::with_limits(1_000, 8, 8);
        let issued = tokens
            .issue(&caller("c1"), "/ws", &facts("v1"), 100, 0)
            .unwrap();
        assert_eq!(issued.token.len(), 32);
        assert_eq!(issued.expires_at, "1970-01-01T00:00:01.000Z");
        assert!(
            !serde_json::to_string(&issued).unwrap().contains("/ws"),
            "no path leaks"
        );
        let record = tokens.redeem(&issued.token, &caller("c1"), 500).unwrap();
        assert_eq!(record.workspace, "/ws");
        assert_eq!(record.target["versionId"], "v1");
        assert!(
            tokens.redeem(&issued.token, &caller("c2"), 500).is_err(),
            "another connection"
        );
        let mut other_run = caller("c1");
        other_run.service_epoch = 2;
        assert!(
            tokens.redeem(&issued.token, &other_run, 500).is_err(),
            "another service run"
        );
        assert!(
            tokens.redeem("nope", &caller("c1"), 500).is_err(),
            "malformed"
        );
        assert!(
            tokens.redeem(&issued.token, &caller("c1"), 1_000).is_err(),
            "expired"
        );
        assert_eq!(tokens.live(), 0);
    }

    #[test]
    fn project_tokens_cannot_be_redeemed_in_another_workspace_or_session() {
        let tokens = DownloadTokens::with_limits(1_000, 8, 8);
        let mut project = caller("c1");
        project.session_id = None;
        project.workspace = "/game-a".into();
        let token = tokens
            .issue(&project, "/game-a", &facts("v1"), 100, 0)
            .unwrap();
        let mut other = project.clone();
        other.workspace = "/game-b".into();
        assert!(tokens.redeem(&token.token, &other, 100).is_err());
        other = project.clone();
        other.session_id = Some("s1".into());
        assert!(tokens.redeem(&token.token, &other, 100).is_err());
        assert!(tokens.redeem(&token.token, &project, 100).is_ok());
    }

    #[test]
    fn re_minting_reuses_and_a_disconnect_or_ceiling_refuses() {
        let tokens = DownloadTokens::with_limits(1_000, 2, 8);
        let first = tokens
            .issue(&caller("c1"), "/ws", &facts("v1"), 100, 0)
            .unwrap();
        let again = tokens
            .issue(&caller("c1"), "/ws", &facts("v1"), 100, 10)
            .unwrap();
        assert_eq!(first.token, again.token);
        assert_eq!(tokens.live(), 1);
        tokens
            .issue(&caller("c1"), "/ws", &facts("v2"), 100, 20)
            .unwrap();
        tokens
            .issue(&caller("c1"), "/ws", &facts("v3"), 100, 30)
            .unwrap();
        assert_eq!(tokens.live(), 2, "the per-caller cap evicts the oldest");
        assert!(tokens.redeem(&first.token, &caller("c1"), 40).is_err());
        assert!(
            tokens
                .issue(&caller("c1"), "/ws", &facts("v4"), 5, 0)
                .is_err(),
            "past the ceiling"
        );
        tokens.drop_connection("c1");
        assert_eq!(tokens.live(), 0);
    }
}
