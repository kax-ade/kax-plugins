use super::{
    store::{err, now, Quota},
    *,
};
use crate::web_preview::Capture;
use base64::Engine;
use serde_json::{json, Value};
use std::{fs, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    sync::watch,
};

/// Only compiled-in helper source executes. The package supplies its installed
/// Playwright dependency; project content is only loaded inside isolated Chrome.
#[allow(clippy::too_many_arguments)] // Native custody, runtime paths and cancellation are explicit inputs.
pub(super) async fn run(
    store: Store,
    mut receipt: HiddenReceipt,
    capture: Capture,
    node: &Path,
    package_entry: &Path,
    program: Program,
    quota: Quota,
    mut cancel: watch::Receiver<bool>,
) -> Result<(), String> {
    let temporary = tempfile::Builder::new()
        .prefix("cadre-native-playtest-")
        .tempdir()
        .map_err(err)?;
    for (name, source) in [
        ("browser.mjs", include_str!("browser.mjs")),
        ("program.mjs", include_str!("program.mjs")),
        ("probe.mjs", include_str!("probe.mjs")),
        ("lifecycle.mjs", include_str!("lifecycle.mjs")),
    ] {
        fs::write(temporary.path().join(name), source).map_err(err)?;
    }
    // The active receipt pins its already-retained source: no second full
    // export copy can survive a daemon crash outside the source budget.
    let files = store.helper_assets(&receipt, &capture)?;
    let entry = capture.info().entry.clone();
    drop(capture);
    fs::write(
        temporary.path().join("config.json"),
        serde_json::to_vec(
            &json!({"entry":entry,"files":files,"program":program,"packageEntry":package_entry}),
        )
        .map_err(err)?,
    )
    .map_err(err)?;
    let mut command = cadre_process::tokio_command(node);
    command
        .arg(temporary.path().join("browser.mjs"))
        .arg(temporary.path().join("config.json"))
        .current_dir(temporary.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    // Inherit kernel locks into the fixed supervisor. If the daemon crashes its
    // stdin closes; the supervisor closes Chrome before exiting/releasing quota.
    quota.inherit(&mut command)?;
    if *cancel.borrow() {
        return Err("cancelled".into());
    }
    receipt.state = "running".into();
    store.update(&receipt)?;
    let mut child = crate::godot_play::runtime::OwnedChild::spawn(command).map_err(err)?;
    let stdin = child.take_stdin();
    let stdout = child
        .take_stdout()
        .ok_or("Browser helper stdout unavailable.")?;
    let mut reader = BufReader::new(stdout);
    let mut messages = 0;
    let deadline = tokio::time::sleep(Duration::from_millis(program.ceiling_ms()));
    tokio::pin!(deadline);
    let outcome: Result<(), String> = async {
        loop {
            let mut line = Vec::new();
            let mut bounded = (&mut reader).take(3 * 1024 * 1024 + 1);
            let read = bounded.read_until(b'\n', &mut line);
            let count = tokio::select! {
                _=cancel.changed()=>return Err("cancelled".into()),
                _=&mut deadline=>return Err("The bounded playtest timed out.".into()),
                result=read=>result.map_err(err)?,
            };
            if count == 0 {
                break;
            }
            messages += 1;
            if line.len() > 3 * 1024 * 1024 || messages > 4096 {
                return Err("Browser observations exceeded their budget.".into());
            }
            let value: Value = serde_json::from_slice(&line).map_err(err)?;
            match value["kind"].as_str() {
                Some("frame") => {
                    let png = base64::engine::general_purpose::STANDARD
                        .decode(value["png"].as_str().ok_or("Missing PNG.")?)
                        .map_err(err)?;
                    store.frame(
                        &mut receipt,
                        &png,
                        value["actionIndex"].as_u64().unwrap_or(0) as usize,
                    )?;
                }
                Some("action") => receipt.actions.push(value["value"].clone()),
                Some("sample" | "observation" | "phase") => receipt
                    .observations
                    .push(json!({"kind":value["kind"],"value":value["value"]})),
                Some("report") => receipt.report = Some(value["value"].clone()),
                Some("failure") => {
                    return Err(value["error"]
                        .as_str()
                        .unwrap_or("Browser helper failed.")
                        .to_owned())
                }
                _ => return Err("Unknown native browser observation.".into()),
            }
            store.update(&receipt)?;
        }
        if receipt.report.is_none() {
            return Err("Browser stopped before producing a report.".into());
        }
        Ok(())
    }
    .await;
    // EOF requests graceful Chrome shutdown. A bounded grace is followed by an
    // owned group kill, always before releasing admission or source custody.
    drop(stdin);
    let exit = match tokio::time::timeout(Duration::from_secs(45), child.wait()).await {
        Ok(exit) => exit.map_err(err),
        Err(_) => {
            child.kill_group();
            child.wait().await.map_err(err)
        }
    };
    let outcome = outcome.and_then(|()| {
        if exit?.success() {
            Ok(())
        } else {
            Err("Browser helper exited unsuccessfully.".into())
        }
    });
    receipt.finished_at = Some(now());
    match &outcome {
        Ok(()) => receipt.state = "completed".into(),
        Err(error) => {
            receipt.state = if error == "cancelled" {
                "cancelled"
            } else {
                "failed"
            }
            .into();
            receipt.error = Some(error.clone());
            receipt.report = None;
        }
    }
    store.update(&receipt)?;
    drop(quota);
    outcome
}
