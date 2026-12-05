//! Shared microkernel primitives for extracted native CADRE studio/engine plugins.

#[cfg(feature = "godot")]
pub mod godot_discovery;
#[cfg(feature = "godot")]
pub mod godot_projects;
#[cfg(feature = "http")]
pub mod http;
#[cfg(feature = "custody")]
pub mod native_files;
#[cfg(feature = "node-supervisor")]
pub mod node_supervisor;
#[cfg(feature = "owned-child")]
pub mod owned_child;
#[cfg(feature = "custody")]
pub mod toolbox_custody;

use std::path::{Path, PathBuf};

use cadre_plugin_sdk::{CallRequest, PluginError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Structured studio error preserving wire parity with `cadred::asset_studio::StudioError`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudioError {
    pub code: String,
    pub message: String,
    pub recoverable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub denial: Option<String>,
}

pub type StudioResult<T> = Result<T, StudioError>;

impl StudioError {
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            recoverable: false,
            denial: None,
        }
    }

    #[must_use]
    pub fn recoverable(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            recoverable: true,
            ..Self::new(code, message)
        }
    }

    #[must_use]
    pub fn denied(reason: &str, message: &str) -> Self {
        Self {
            denial: Some(reason.to_owned()),
            ..Self::new("FORBIDDEN", message)
        }
    }
}

impl From<StudioError> for PluginError {
    fn from(err: StudioError) -> Self {
        if let Some(reason) = err.denial {
            PluginError::new(format!("DENIED:{reason}"), err.message)
        } else if err.recoverable {
            PluginError::new(err.code, err.message).retryable()
        } else {
            PluginError::new(err.code, err.message)
        }
    }
}

/// Lowercase hex encoding of arbitrary bytes.
#[must_use]
pub fn lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Lowercase SHA-256 hex digest of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    lower_hex(&Sha256::digest(bytes))
}

/// Enforce that an incoming call came over the local desktop socket from the machine owner.
pub fn require_local_owner(
    req: &CallRequest,
    denial_reason: &str,
    message: &str,
) -> StudioResult<()> {
    if req.caller.is_relay || req.caller.role.as_deref() != Some("owner") {
        return Err(StudioError::denied(denial_reason, message));
    }
    Ok(())
}

/// Return the plugin state directory injected by `cadred` (`CADRE_PLUGIN_STATE_DIR`).
#[must_use]
pub fn state_dir() -> PathBuf {
    std::env::var_os("CADRE_PLUGIN_STATE_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("cadre-plugin-state"))
}

const ALLOWED_SERVICE_ENV_NAMES: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "TEMP",
    "TMP",
    "TMPDIR",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "LANG",
    "LC_ALL",
];

/// Filter host environment variables down to OS basics before spawning a supervised Node helper.
#[must_use]
pub fn filtered_service_env(
    source: impl IntoIterator<Item = (String, String)>,
) -> Vec<(String, String)> {
    source
        .into_iter()
        .filter(|(name, _)| {
            ALLOWED_SERVICE_ENV_NAMES
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(name))
        })
        .collect()
}

/// Read a persisted plugin settings file (`<state_dir>/<plugin_id>.json`), returning an empty map
/// if absent or unreadable.
#[must_use]
pub fn read_plugin_config(
    state_dir: &Path,
    plugin_id: &str,
) -> serde_json::Map<String, serde_json::Value> {
    let path = state_dir.join(format!("{plugin_id}.json"));
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_error_converts_with_denial_and_retryable_fidelity() {
        let denied: PluginError = StudioError::denied("local-only", "local only").into();
        assert_eq!(denied.code, "DENIED:local-only");
        assert!(!denied.retryable);

        let rec: PluginError = StudioError::recoverable("GAME_EXPORT", "busy").into();
        assert_eq!(rec.code, "GAME_EXPORT");
        assert!(rec.retryable);

        let plain: PluginError = StudioError::new("INTERNAL", "boom").into();
        assert_eq!(plain.code, "INTERNAL");
        assert!(!plain.retryable);
    }

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
