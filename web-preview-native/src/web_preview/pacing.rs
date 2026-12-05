//! Explicit owner execution of a captured Godot project's cooperative bot.
//! Output is game/bot-reported; neither the copy nor limits are an OS sandbox.
use super::Capture;
use crate::asset_studio::{StudioError, StudioResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::io::{AsyncRead, AsyncReadExt};

pub(super) const PROFILES: [&str; 3] = ["busy", "normal", "casual"];
pub(super) const CAP: u64 = 600;
pub(super) const SEED: u64 = 123;
const MAX_OUTPUT: usize = 1024 * 1024;
const MARKER: &str = "CADRE_PACE_RESULT ";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Moment {
    id: String,
    name: String,
    seconds: Option<f64>,
    from: String,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Targets {
    pub file: String,
    moments: Vec<Moment>,
}
fn fail(message: &str) -> StudioError {
    StudioError::recoverable("PACING_UNAVAILABLE", message)
}
fn id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_lowercase()
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}
pub(super) fn targets(capture: &Capture) -> StudioResult<Targets> {
    for file in ["data/pace.json", "public/data/pace.json"] {
        let Some(bytes) = capture
            .read_named(file, 64 * 1024)
            .map_err(|_| fail("Pace targets exceed 64 KiB."))?
        else {
            continue;
        };
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|_| fail("Pace targets must be JSON."))?;
        let moments = value
            .get("moments")
            .and_then(Value::as_object)
            .filter(|v| !v.is_empty() && v.len() <= 24)
            .ok_or_else(|| fail("Provide 1–24 authored pace moments."))?;
        let mut result = Vec::new();
        for (key, target) in moments {
            if !id(key) || !target.is_object() {
                return Err(fail("Invalid authored pace moment."));
            }
            let name = match target.get("name") {
                None => key.as_str(),
                Some(Value::String(name)) => name.as_str(),
                _ => return Err(fail("Pace moment names must be plain text.")),
            };
            if name.len() > 240 || name.chars().any(char::is_control) {
                return Err(fail("Pace moment names must be short plain text."));
            }
            let from = match target.get("from") {
                None => "start",
                Some(Value::String(from)) => from.as_str(),
                _ => return Err(fail("Pace timing must be from start or round.")),
            };
            if !["start", "round"].contains(&from) {
                return Err(fail("Pace timing must be from start or round."));
            }
            // A malformed/missing target is unknown, rather than a fabricated
            // number or a reason to discard the other authored moments.
            let positive = |value: Option<&Value>, scale: f64| {
                value
                    .and_then(Value::as_f64)
                    .map(|v| v * scale)
                    .filter(|v| v.is_finite() && *v > 0. && *v <= 21600.)
            };
            let seconds = positive(target.get("seconds"), 1.)
                .or_else(|| positive(target.get("minutes"), 60.));
            result.push(Moment {
                id: key.clone(),
                name: name.into(),
                seconds,
                from: from.into(),
            });
        }
        return Ok(Targets {
            file: file.into(),
            moments: result,
        });
    }
    Err(fail(
        "Add data/pace.json or public/data/pace.json with authored moments.",
    ))
}

pub(super) struct Measurement {
    pub id: String,
    pub cancelled: Arc<AtomicBool>,
    data: Mutex<Data>,
}
struct Data {
    state: &'static str,
    result: Option<Value>,
    error: Option<String>,
    expires: Instant,
}
impl Measurement {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            id: uuid::Uuid::new_v4().to_string(),
            cancelled: Arc::new(AtomicBool::new(false)),
            data: Mutex::new(Data {
                state: "measuring",
                result: None,
                error: None,
                expires: Instant::now() + Duration::from_secs(10),
            }),
        })
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
    pub fn done(&self) -> bool {
        self.data.lock().unwrap().state != "measuring"
    }
    pub fn expired(&self) -> bool {
        Instant::now() > self.data.lock().unwrap().expires
    }
    pub fn snapshot(&self, renew: bool) -> Value {
        let mut d = self.data.lock().unwrap();
        if renew {
            d.expires = Instant::now() + Duration::from_secs(10);
        }
        json!({"id":self.id,"state":d.state,"source":"game-bot-reported","result":d.result,"error":d.error})
    }
    pub fn finish(&self, result: StudioResult<Value>) {
        let mut d = self.data.lock().unwrap();
        if self.cancelled.load(Ordering::SeqCst) {
            d.state = "cancelled";
        } else {
            match result {
                Ok(value) => {
                    d.state = "completed";
                    d.result = Some(value)
                }
                Err(error) => {
                    d.state = "failed";
                    d.error = Some(error.message)
                }
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    profile: String,
    capped: bool,
    frames: u64,
    marks: BTreeMap<String, Value>,
}
fn report(stdout: &[u8], profile: &str, targets: &Targets) -> StudioResult<Value> {
    let output = std::str::from_utf8(stdout).map_err(|_| fail("Godot returned invalid text."))?;
    let lines: Vec<_> = output
        .lines()
        .filter_map(|line| line.strip_prefix(MARKER))
        .collect();
    if lines.len() != 1 {
        return Err(fail(
            "The game bot did not report exactly one complete outcome.",
        ));
    }
    let report: Report = serde_json::from_str(lines[0])
        .map_err(|_| fail("The game bot returned an invalid outcome."))?;
    if report.profile != profile || report.frames > CAP * 60 || report.marks.len() > 256 {
        return Err(fail("The game bot returned an invalid outcome."));
    }
    let mut observations = Vec::new();
    for target in &targets.moments {
        let mark = report.marks.get(&target.id);
        let observed = mark
            .and_then(|m| {
                m.get(if target.from == "round" {
                    "round"
                } else {
                    "at"
                })
            })
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0. && *n <= 21600.);
        let verdict = match (observed, target.seconds) {
            (_, None) => "unknown",
            (Some(actual), Some(expected)) if (actual - expected).abs() <= expected * 0.2 => "met",
            (Some(actual), Some(expected)) if actual < expected => "early",
            (Some(_), Some(_)) => "late",
            (None, _) if mark.is_none() => "unreached",
            _ => "unknown",
        };
        observations.push(json!({"id":target.id,"name":target.name,"from":target.from,"targetSeconds":target.seconds,"observedSeconds":observed,"verdict":verdict}));
    }
    Ok(
        json!({"profile":profile,"capped":report.capped,"frames":report.frames,"moments":observations}),
    )
}

async fn read_bounded(mut stream: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let count = stream.read(&mut chunk).await?;
        if count == 0 {
            return Ok(bytes);
        }
        if bytes.len() + count > MAX_OUTPUT {
            return Err(io::Error::other("Godot output exceeds 1 MiB per stream"));
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
}
async fn command(
    engine: &Path,
    project: &Path,
    private: &Path,
    args: &[&str],
) -> StudioResult<Vec<u8>> {
    let mut cmd = cadre_process::tokio_command(engine);
    cmd.args(["--headless", "--path"])
        .arg(project)
        .args(args)
        .current_dir(project)
        .env_clear()
        .env("HOME", private)
        .env("TMPDIR", private)
        .env("XDG_DATA_HOME", private.join("data"))
        .env("XDG_CONFIG_HOME", private.join("config"))
        .env("XDG_CACHE_HOME", private.join("cache"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        cmd.env("PATH", "/usr/bin:/bin").process_group(0);
    }
    #[cfg(windows)]
    {
        let system_root = std::env::var_os("SYSTEMROOT")
            .unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows"));
        let system_drive =
            std::env::var_os("SystemDrive").unwrap_or_else(|| std::ffi::OsString::from("C:"));
        let mut path = std::ffi::OsString::from(&system_root);
        path.push(r"\System32;");
        path.push(&system_root);
        cmd.env("SYSTEMROOT", &system_root)
            .env("WINDIR", &system_root)
            .env("SystemDrive", system_drive)
            .env("PATH", path)
            .env("USERPROFILE", private)
            .env("TEMP", private)
            .env("TMP", private)
            .env("APPDATA", private.join("data"))
            .env("LOCALAPPDATA", private.join("cache"))
            .creation_flags(0x0800_0000);
    }
    // The process-construction crate owns the audited pre-exec hook. These
    // limits bound the managed process; project code still has owner access.
    #[cfg(target_os = "macos")]
    cadre_process::set_child_resource_limits(
        cmd.as_std_mut(),
        cadre_process::ChildResourceLimits {
            cpu_seconds: 30,
            file_bytes: 16 * 1024 * 1024,
            open_files: 256,
        },
    );
    let mut child = crate::godot_play::runtime::OwnedChild::spawn(cmd)
        .map_err(|_| fail("Godot could not start."))?;
    let stdout = child.take_stdout().unwrap();
    let stderr = child.take_stderr().unwrap();
    let (status, stdout, _stderr) =
        tokio::try_join!(child.wait(), read_bounded(stdout), read_bounded(stderr))
            .map_err(|_| fail("Godot failed or exceeded its output limit."))?;
    if !status.success() {
        return Err(fail(
            "Godot could not import or run this project's cooperative bot.",
        ));
    }
    Ok(stdout)
}

pub(super) async fn execute(
    capture: Capture,
    targets: Targets,
    cancelled: Arc<AtomicBool>,
    jobs: Arc<tokio::sync::Semaphore>,
) -> StudioResult<Value> {
    let (engine, version) = crate::godot_play::projects::engine(None).await?;
    execute_with_engine(capture, targets, cancelled, jobs, &engine, &version).await
}

fn check_cancelled(cancelled: &AtomicBool) -> StudioResult<()> {
    if cancelled.load(Ordering::SeqCst) {
        Err(StudioError::recoverable(
            "CANCELLED",
            "Measurement cancelled.",
        ))
    } else {
        Ok(())
    }
}

async fn execute_with_engine(
    capture: Capture,
    targets: Targets,
    cancelled: Arc<AtomicBool>,
    jobs: Arc<tokio::sync::Semaphore>,
    engine: &Path,
    version: &str,
) -> StudioResult<Value> {
    let revision = capture.info().revision.clone();
    let capture = Arc::new(capture);
    let mut results = Vec::new();
    for profile in PROFILES {
        let permit = jobs
            .clone()
            .try_acquire_owned()
            .map_err(|_| fail("Pacing I/O is busy."))?;
        let captured = capture.clone();
        let copy_cancelled = cancelled.clone();
        let (temporary, runner) = tokio::task::spawn_blocking(move || -> io::Result<_> {
            let _permit = permit;
            let temp = tempfile::Builder::new().prefix("cadre-pace-").tempdir()?;
            let project = temp.path().join("project");
            std::fs::create_dir(&project)?;
            captured.materialize(&project, &copy_cancelled)?;
            std::fs::create_dir(temp.path().join("private"))?;
            let runner = format!("cadre_pacing_{}", uuid::Uuid::new_v4().simple());
            let runner_path = project.join(&runner);
            std::fs::create_dir(&runner_path)?;
            std::fs::write(runner_path.join("runner.gd"), RUNNER)?;
            std::fs::write(runner_path.join("runner.tscn"), format!("[gd_scene load_steps=2 format=3]\n[ext_resource type=\"Script\" path=\"res://{runner}/runner.gd\" id=\"1\"]\n[node name=\"CadrePacing\" type=\"Node\"]\nscript = ExtResource(\"1\")\n"))?;
            Ok((temp, runner))
        }).await.map_err(|_| fail("Pacing copy failed."))?.map_err(|_| fail("Pacing copy failed."))?;
        let project = temporary.path().join("project");
        let private = temporary.path().join("private");
        check_cancelled(&cancelled)?;
        command(engine, &project, &private, &["--editor", "--import"]).await?;
        check_cancelled(&cancelled)?;
        let scene = format!("res://{runner}/runner.tscn");
        let stdout = command(
            engine,
            &project,
            &private,
            &[
                "--fixed-fps",
                "60",
                "--disable-render-loop",
                &scene,
                "--",
                profile,
            ],
        )
        .await?;
        results.push(report(&stdout, profile, &targets)?);
    }
    Ok(
        json!({"revision":revision,"engineVersion":version,"seed":SEED,"fps":60,"capSeconds":CAP,"source":"game-bot-reported","targets":targets,"profiles":results}),
    )
}

// Independently authored adapter for the game's Pace + pace_bot.gd contract.
const RUNNER: &str = r#"extends Node
var frames := 0
var ended := false
var profile := "normal"
var pace: Node
var bot: Node
func _ready() -> void:
    profile = OS.get_cmdline_user_args()[0]
    pace = get_node_or_null("/root/Pace")
    if pace == null or not pace.has_method("reset"):
        get_tree().quit(2)
        return
    seed(123)
    pace.call("reset")
    pace.set("step", 1.0 / 60.0)
    var script = load("res://pace_bot.gd")
    if script == null or not script.can_instantiate():
        get_tree().quit(2)
        return
    var made = script.new()
    if not made is Node:
        get_tree().quit(2)
        return
    bot = made
    bot.set("player", profile)
    bot.set("seed", 123)
    if bot.has_signal("finished"):
        bot.connect("finished", _finish.bind(false), CONNECT_ONE_SHOT)
    add_child(bot)
func _process(_delta: float) -> void:
    if ended:
        return
    frames += 1
    if frames >= 36000:
        # The parent processes before its child bot. Let the bot observe this
        # final fixed tick, including a finished signal, before collecting.
        _finish.call_deferred(true)
func _finish(capped: bool) -> void:
    if ended:
        return
    ended = true
    var marks = pace.get("marks")
    print("CADRE_PACE_RESULT " + JSON.stringify({"profile": profile, "frames": frames, "capped": capped, "marks": marks}))
    get_tree().quit()
"#;

#[cfg(all(test, unix))]
mod tests;
