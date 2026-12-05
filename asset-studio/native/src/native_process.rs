//! A bounded, independently reaped stdio connection for subscription image jobs.
use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use cadre_adapter::codex::executable::{codex_app_server_env, resolve_codex_app_server_command};
use cadre_adapter::jsonrpc::Transport;
use cadre_adapter::path_search::{PathSearchDeps, Platform};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

use super::{StudioError, StudioResult};

pub(super) trait ImageLauncher: Send + Sync {
    fn launch(&self, cwd: &Path) -> StudioResult<Arc<dyn Transport>>;
    fn codex_home(&self) -> std::path::PathBuf;
}

pub(super) struct NativeLauncher;
impl ImageLauncher for NativeLauncher {
    fn codex_home(&self) -> std::path::PathBuf {
        std::env::var_os("CODEX_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| cadre_daemon_support::home::home_dir().join(".codex"))
    }
    fn launch(&self, cwd: &Path) -> StudioResult<Arc<dyn Transport>> {
        let resolved = resolve_codex_app_server_command(&PathSearchDeps::host())
            .map_err(|e| StudioError::recoverable("CODEX_UNAVAILABLE", e))?;
        let inherited = std::env::vars().collect();
        let env = codex_app_server_env(
            &resolved.path_dirs,
            &inherited,
            Platform::host(),
            &Default::default(),
        );
        let mut command = cadre_process::tokio_command(resolved.command);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        if let Some(env) = env {
            command.env_clear().envs(env);
        }
        // This route never receives a Cadre provider profile or API-key fallback. The actual
        // account/read response is checked as well, before a thread or turn is created.
        for name in [
            "OPENAI_API_KEY",
            "CODEX_API_KEY",
            "OPENAI_BASE_URL",
            "AZURE_OPENAI_API_KEY",
        ] {
            command.env_remove(name);
        }
        command
            .args([
                "-c",
                "model_provider=\"openai\"",
                "-c",
                "forced_login_method=\"chatgpt\"",
                "-c",
                "features.plugins=false",
                "-c",
                "features.apps=false",
                "-c",
                "features.hooks=false",
                "-c",
                "features.codex_hooks=false",
                "-c",
                "features.plugin_hooks=false",
                "app-server",
            ])
            .current_dir(cwd)
            .kill_on_drop(true)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = command.spawn().map_err(|e| {
            StudioError::recoverable("CODEX_UNAVAILABLE", format!("Could not start Codex: {e}"))
        })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| StudioError::new("CODEX_PIPE", "No Codex input pipe."))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| StudioError::new("CODEX_PIPE", "No Codex output pipe."))?;
        let (kill, mut stop) = watch::channel(false);
        let (outbound, mut writes) = mpsc::channel::<Value>(16);
        let (reads, inbound) = mpsc::channel(64);
        let failure = Arc::new(Mutex::new(None));
        let failed = Arc::clone(&failure);
        let stop_on_failure = kill.clone();
        tokio::spawn(async move {
            while let Some(value) = writes.recv().await {
                let line = format!("{value}\n");
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            let mut reader = tokio::io::BufReader::new(stdout);
            loop {
                let mut line = Vec::new();
                let count = (&mut reader)
                    .take(48 * 1024 * 1024 + 1)
                    .read_until(b'\n', &mut line)
                    .await;
                match count {
                    Ok(0) => break,
                    Ok(n) if n <= 48 * 1024 * 1024 => match decode_frame(&line) {
                        Ok(value) => {
                            if reads.send(value).await.is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            *failed.lock().unwrap() = Some(error);
                            break;
                        }
                    },
                    _ => {
                        *failed.lock().unwrap() =
                            Some("Codex output exceeded its bounded frame or failed.".into());
                        break;
                    }
                }
            }
            stop_on_failure.send_replace(true);
        });
        tokio::spawn(async move {
            tokio::select! {
                _ = child.wait() => {},
                _ = stop.changed() => { let _ = child.start_kill(); let _ = child.wait().await; }
            }
        });
        Ok(Arc::new(NativeTransport {
            outbound,
            inbound: tokio::sync::Mutex::new(inbound),
            kill,
            failure,
        }))
    }
}

struct NativeTransport {
    outbound: mpsc::Sender<Value>,
    inbound: tokio::sync::Mutex<mpsc::Receiver<Value>>,
    kill: watch::Sender<bool>,
    failure: Arc<Mutex<Option<String>>>,
}
impl std::fmt::Debug for NativeTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NativeImageTransport")
    }
}
#[async_trait]
impl Transport for NativeTransport {
    fn send(&self, message: &Value) {
        if self.outbound.try_send(message.clone()).is_err() {
            *self.failure.lock().unwrap() = Some("Codex request queue is full or closed.".into());
            self.close();
        }
    }
    async fn recv(&self) -> Option<Value> {
        self.inbound.lock().await.recv().await
    }
    fn close(&self) {
        self.kill.send_replace(true);
    }
    fn failure(&self) -> Option<String> {
        self.failure.lock().unwrap().clone()
    }
}
impl Drop for NativeTransport {
    fn drop(&mut self) {
        self.kill.send_replace(true);
    }
}

// Native image notifications duplicate the PNG as base64; retain only bounded metadata.
fn decode_frame(line: &[u8]) -> Result<Value, String> {
    let mut value: Value = serde_json::from_slice(line).map_err(|e| e.to_string())?;
    if value["params"]["item"]["type"] == "imageGeneration" {
        if let Some(item) = value["params"]["item"].as_object_mut() {
            item.remove("result");
        }
    }
    if serde_json::to_vec(&value).map_err(|e| e.to_string())?.len() > 1024 * 1024 {
        return Err("Codex metadata exceeded its bounded frame.".into());
    }
    Ok(value)
}

#[cfg(test)]
#[path = "native_process_tests.rs"]
mod tests;
