//! Fixed Blender jobs: private static GLB snapshots, bounded processes and durable private receipts.
use cadre_plugin_studio_common::{StudioError, StudioResult};
use serde_json::{json, Value};
#[cfg(unix)]
use std::io::Read;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::io::AsyncReadExt;

const LIMIT: usize = 4 * 1024 * 1024;
const HELPER: &str = include_str!("../../blender-tools.py");
pub const METHODS: &[&str] = &[
    "blender.editor.open",
    "blender.editor.reopen",
    "blender.editor.history",
    "blender.editor.saves",
    "blender.editor.bindChat",
    "blender.editor.dismissSave",
    "blender.editor.closeSave",
    "blender.editor.storage",
    "blender.editor.forgetStored",
    "blender.editor.export",
    "blender.editor.forget",
    "blender.program.discover",
    "blender.program.select",
    "blender.program.reset",
    "blender.program.installation",
    "blender.program.install",
    "blender.program.cancelInstall",
    "blender.probe",
    "blender.run",
    "blender.page",
    "blender.thumbnail",
    "blender.discard",
    "blender.cancel",
    "blender.history",
    "blender.restore",
    "blender.forget",
    "blender.imported",
    "blender.importing",
    "blender.bindIntent",
    "blender.bindingEnded",
    "blender.importEnded",
    "blender.storage",
    "blender.forgetStored",
];
fn error(message: impl Into<String>) -> StudioError {
    StudioError::recoverable("BLENDER_TOOL", message)
}
fn io(e: impl std::fmt::Display) -> StudioError {
    error(e.to_string())
}
pub fn hash(bytes: &[u8]) -> String {
    cadre_plugin_studio_common::sha256_hex(bytes)
}

#[path = "blender_receipts.rs"]
mod receipts;
pub use receipts::Results;
#[path = "blender_editors.rs"]
pub mod editors;
#[path = "blender_installer.rs"]
pub mod installer;
#[path = "blender_programs.rs"]
pub mod programs;

pub(crate) fn is_blender_executable_name(path: &Path) -> bool {
    #[cfg(windows)]
    {
        path.file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("blender.exe"))
    }
    #[cfg(not(windows))]
    {
        path.file_name().and_then(|s| s.to_str()) == Some("Blender")
    }
}

fn default_executable_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(found) = programs::default_windows_installs().into_iter().next() {
            return found.0;
        }
        PathBuf::from(r"C:\Program Files\Blender Foundation\Blender 5.2\blender.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/Applications/Blender.app/Contents/MacOS/Blender")
    }
}

pub fn executable(params: &Value) -> StudioResult<PathBuf> {
    let default_path;
    let path = match params["executable"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() < 4096)
    {
        Some(selected) => Path::new(selected),
        None => {
            default_path = default_executable_path();
            default_path.as_path()
        }
    };
    if !path.is_absolute() || !is_blender_executable_name(path) {
        return Err(error(if cfg!(windows) {
            "Choose the absolute blender.exe executable path."
        } else {
            "Choose the absolute Blender executable inside Blender.app."
        }));
    }
    #[cfg(windows)]
    {
        let raw_id = cadre_daemon_support::win_fs::physical_identity(path).map_err(|_| {
            error("Blender was not found. Install Blender 4.2–5.x from blender.org, then enter its executable path.")
        })?;
        if raw_id.is_dir {
            return Err(error("The selected Blender is not a regular executable."));
        }
    }
    let canonical = path.canonicalize().map_err(|_| {
        error("Blender was not found. Install Blender 4.2–5.x from blender.org, then enter its executable path.")
    })?;
    #[cfg(windows)]
    {
        let id = cadre_daemon_support::win_fs::physical_identity(&canonical).map_err(io)?;
        if id.is_dir {
            return Err(error("The selected Blender is not a regular executable."));
        }
    }
    #[cfg(not(windows))]
    if !std::fs::metadata(&canonical).map_err(io)?.is_file() {
        return Err(error("The selected Blender is not a regular executable."));
    }
    Ok(canonical)
}
fn version(bytes: &[u8]) -> StudioResult<String> {
    let line = std::str::from_utf8(bytes)
        .map_err(io)?
        .lines()
        .next()
        .unwrap_or("");
    let number = line
        .strip_prefix("Blender ")
        .ok_or_else(|| error("The selected program did not identify itself as Blender."))?;
    let parsed = semver::Version::parse(number.split_whitespace().next().unwrap_or(""))
        .map_err(|_| error("The selected program returned an invalid Blender version."))?;
    let major = parsed.major;
    let minor = parsed.minor;
    if !((major == 4 && minor >= 2) || major == 5) || line.len() > 120 {
        return Err(error("Supported Blender versions are 4.2–5.x."));
    }
    Ok(line.into())
}
pub fn options(params: &Value) -> StudioResult<Value> {
    match params["operation"].as_str() {
        Some("editor-export") => Ok(json!({"operation":"editor-export"})),
        Some("repair") => Ok(json!({"operation":"repair"})),
        Some("simplify") => {
            let triangles = params["triangles"]
                .as_u64()
                .filter(|n| (12..=50000).contains(n))
                .ok_or_else(|| error("Choose 12–50,000 target triangles."))?;
            Ok(json!({"operation":"simplify","triangles":triangles}))
        }
        Some("fit") => {
            let height = params["height"]
                .as_f64()
                .filter(|n| n.is_finite() && (0.05..=50.0).contains(n))
                .ok_or_else(|| error("Choose a height between 0.05 and 50 metres."))?;
            let turn = params["turn"]
                .as_u64()
                .filter(|n| [0, 90, 180, 270].contains(n))
                .ok_or_else(|| error("Choose a quarter turn."))?;
            Ok(json!({"operation":"fit","height":height,"turn":turn}))
        }
        _ => Err(error("Choose simplify, repair or fit.")),
    }
}
/// Static, self-contained GLBs only. No asset URL, extension, skin or animation reaches Blender.
pub fn validate(bytes: &[u8]) -> StudioResult<()> {
    let invalid = || {
        error(
            "Use a self-contained static GLB under 4 MiB, without skins, animation or extensions.",
        )
    };
    let u32at = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
    if bytes.len() < 20
        || bytes.len() > LIMIT
        || &bytes[..4] != b"glTF"
        || u32at(4) != 2
        || u32at(8) != bytes.len()
    {
        return Err(invalid());
    }
    let mut offset = 12;
    let mut document = None;
    let mut bin = false;
    let mut binary_len = 0;
    while offset < bytes.len() {
        if offset + 8 > bytes.len() {
            return Err(invalid());
        }
        let len = u32at(offset);
        let kind = u32at(offset + 4);
        let end = offset
            .checked_add(8)
            .and_then(|n| n.checked_add(len))
            .filter(|n| *n <= bytes.len())
            .ok_or_else(invalid)?;
        if !len.is_multiple_of(4) {
            return Err(invalid());
        }
        match kind {
            0x4e4f534a if document.is_none() && offset == 12 => {
                document =
                    Some(serde_json::from_slice::<Value>(&bytes[offset + 8..end]).map_err(io)?)
            }
            0x004e4942 if document.is_some() && !bin => {
                bin = true;
                binary_len = len;
            }
            _ => return Err(invalid()),
        }
        offset = end;
    }
    let doc = document.ok_or_else(invalid)?;
    if doc["asset"]["version"] != "2.0"
        || !doc["meshes"]
            .as_array()
            .is_some_and(|a| !a.is_empty() && a.len() <= 128)
        || doc["nodes"].as_array().is_some_and(|a| a.len() > 1024)
        || [
            "skins",
            "animations",
            "extensionsUsed",
            "extensionsRequired",
        ]
        .iter()
        .any(|key| {
            doc.get(key)
                .is_some_and(|v| !v.as_array().is_some_and(|a| a.is_empty()))
        })
    {
        return Err(invalid());
    }
    fn external(value: &Value) -> bool {
        match value {
            Value::Object(map) => map.iter().any(|(k, v)| {
                k == "uri"
                    || (k == "extensions" && !v.as_object().is_some_and(|m| m.is_empty()))
                    || external(v)
            }),
            Value::Array(values) => values.iter().any(external),
            _ => false,
        }
    }
    if doc["meshes"].as_array().unwrap().iter().any(|mesh| {
        mesh["primitives"].as_array().is_some_and(|primitives| {
            primitives.iter().any(|primitive| {
                primitive
                    .get("targets")
                    .is_some_and(|targets| !targets.as_array().is_some_and(|a| a.is_empty()))
            })
        })
    }) {
        return Err(error(
            "Morph targets are not supported by fixed Blender mesh tools.",
        ));
    }
    if let Some(accessors) = doc.get("accessors") {
        let values = accessors
            .as_array()
            .filter(|a| a.len() <= 4096)
            .ok_or_else(invalid)?;
        let mut total = 0u64;
        for accessor in values {
            let count = accessor["count"]
                .as_u64()
                .filter(|n| *n <= 1_000_000)
                .ok_or_else(invalid)?;
            total = total.saturating_add(count);
            if total > 2_000_000 {
                return Err(invalid());
            }
        }
    }
    if let Some(buffers) = doc.get("buffers") {
        let buffers = buffers
            .as_array()
            .filter(|a| a.len() == 1)
            .ok_or_else(invalid)?;
        if !buffers[0]["byteLength"]
            .as_u64()
            .is_some_and(|n| n > 0 && n <= binary_len as u64)
        {
            return Err(invalid());
        }
    }
    if let Some(views) = doc.get("bufferViews") {
        for view in views
            .as_array()
            .filter(|a| a.len() <= 4096)
            .ok_or_else(invalid)?
        {
            let offset = view
                .get("byteOffset")
                .map_or(Some(0), Value::as_u64)
                .ok_or_else(invalid)?;
            let length = view["byteLength"].as_u64().ok_or_else(invalid)?;
            if view["buffer"] != 0 || offset.saturating_add(length) > binary_len as u64 {
                return Err(invalid());
            }
        }
    }
    if external(&doc) {
        return Err(invalid());
    }
    Ok(())
}

/// Every component opens relative to a held directory, refusing symlinks and special files.
#[cfg(unix)]
pub fn snapshot(root: &Path, relative: &str) -> StudioResult<Vec<u8>> {
    use rustix::fs::{open, openat, Mode, OFlags};
    use std::path::Component;
    if relative.len() > 512
        || !relative.ends_with(".glb")
        || !(relative.starts_with("assets/") || relative.starts_with("public/assets/"))
        || relative.contains('\\')
    {
        return Err(error("Choose a .glb inside assets or public/assets."));
    }
    let parts: Vec<_> = Path::new(relative).components().collect();
    if parts.iter().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(error("Invalid model path."));
    }
    let expected = std::fs::metadata(root).map_err(io)?;
    let mut parent = open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io)?;
    let opened = rustix::fs::fstat(&parent).map_err(io)?;
    use std::os::unix::fs::MetadataExt;
    if opened.st_dev as u64 != expected.dev() || opened.st_ino != expected.ino() {
        return Err(error("The workspace root changed."));
    }
    for part in &parts[..parts.len() - 1] {
        parent = openat(
            &parent,
            part.as_os_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io)?;
    }
    let fd = openat(
        &parent,
        parts.last().unwrap().as_os_str(),
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io)?;
    let file = std::fs::File::from(fd);
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() || meta.len() > LIMIT as u64 {
        return Err(error("The model is not a regular GLB under 4 MiB."));
    }
    let mut bytes = Vec::new();
    file.take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    validate(&bytes)?;
    Ok(bytes)
}
#[cfg(windows)]
pub fn snapshot(root: &Path, relative: &str) -> StudioResult<Vec<u8>> {
    use std::path::Component;
    if relative.len() > 512
        || !relative.ends_with(".glb")
        || !(relative.starts_with("assets/") || relative.starts_with("public/assets/"))
        || relative.contains('\\')
    {
        return Err(error("Choose a .glb inside assets or public/assets."));
    }
    let parts: Vec<_> = Path::new(relative).components().collect();
    if parts.iter().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(error("Invalid model path."));
    }
    let bytes = cadre_daemon_support::win_fs::read_bounded(root, Path::new(relative), LIMIT as u64)
        .map_err(io)?;
    validate(&bytes)?;
    Ok(bytes)
}
#[cfg(not(any(unix, windows)))]
pub fn snapshot(_: &Path, _: &str) -> StudioResult<Vec<u8>> {
    Err(error(
        "Fixed Blender tools currently require macOS or Windows.",
    ))
}

async fn capture(pipe: impl tokio::io::AsyncRead + Unpin) -> StudioResult<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take(65537).read_to_end(&mut bytes).await.map_err(io)?;
    if bytes.len() > 65536 {
        Err(error("Blender exceeded its 64 KiB output limit."))
    } else {
        Ok(bytes)
    }
}
pub(super) async fn process(
    engine: &Path,
    job: &Path,
    args: &[&str],
    seconds: u64,
    check: &(dyn Fn() -> StudioResult<()> + Send + Sync),
) -> StudioResult<Vec<u8>> {
    check()?;
    let mut command = cadre_process::tokio_command(engine);
    command
        .args(args)
        .current_dir(job)
        .env_clear()
        .env("HOME", job)
        .env("TMPDIR", job)
        .env("BLENDER_USER_RESOURCES", job.join("resources"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(not(windows))]
    command.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    #[cfg(windows)]
    {
        let system_root = std::env::var_os("SYSTEMROOT")
            .unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows"));
        let system_drive =
            std::env::var_os("SystemDrive").unwrap_or_else(|| std::ffi::OsString::from("C:"));
        let mut path = std::ffi::OsString::from(&system_root);
        path.push(r"\System32;");
        path.push(&system_root);
        command
            .env("SYSTEMROOT", &system_root)
            .env("WINDIR", &system_root)
            .env("SystemDrive", system_drive)
            .env("PATH", path)
            .env("USERPROFILE", job)
            .env("TEMP", job)
            .env("TMP", job)
            .env("APPDATA", job)
            .env("LOCALAPPDATA", job)
            .creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(io)?;
    let out = capture(child.stdout.take().unwrap());
    let err = capture(child.stderr.take().unwrap());
    let consume = async { tokio::try_join!(out, err) };
    tokio::pin!(consume);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let output = loop {
        tokio::select! {
            result = &mut consume => break result,
            _ = tokio::time::sleep(Duration::from_millis(50)) => {
                if let Err(e) = check() { let _ = child.kill().await; return Err(e); }
                if Instant::now() > deadline { let _ = child.kill().await; return Err(error("Blender exceeded its job time limit.")); }
            }
        }
    };
    let (out, _err) = match output {
        Ok(v) => v,
        Err(e) => {
            let _ = child.kill().await;
            return Err(e);
        }
    };
    // A process may close its output before exiting; waiting remains bounded and cancellable.
    loop {
        check().inspect_err(|_| {
            let _ = child.start_kill();
        })?;
        if Instant::now() > deadline {
            let _ = child.kill().await;
            return Err(error("Blender exceeded its job time limit."));
        }
        if let Some(status) = child.try_wait().map_err(io)? {
            return if status.success() {
                Ok(out)
            } else {
                Err(error(
                    "Blender failed. The original model was kept; no result was imported.",
                ))
            };
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
pub(super) const PROBE_TIMEOUT_SECONDS: u64 = 5;

pub async fn probe(
    engine: &Path,
    scratch: &Path,
    check: &(dyn Fn() -> StudioResult<()> + Send + Sync),
) -> StudioResult<String> {
    probe_with_timeout(engine, scratch, PROBE_TIMEOUT_SECONDS, check).await
}

pub(super) async fn probe_with_timeout(
    engine: &Path,
    scratch: &Path,
    seconds: u64,
    check: &(dyn Fn() -> StudioResult<()> + Send + Sync),
) -> StudioResult<String> {
    version(&process(engine, scratch, &["--version"], seconds, check).await?)
}
#[cfg(any(unix, windows))]
pub async fn run(
    engine: &Path,
    scratch: &Path,
    input: &[u8],
    options: &Value,
    check: &(dyn Fn() -> StudioResult<()> + Send + Sync),
) -> StudioResult<(Vec<u8>, Vec<u8>, Value)> {
    if HELPER.is_empty() {
        return Err(error(
            "This daemon was built without the Blender helper package.",
        ));
    }
    validate(input)?;
    std::fs::write(scratch.join("input.glb"), input).map_err(io)?;
    std::fs::write(scratch.join("blender-tools.py"), HELPER).map_err(io)?;
    std::fs::write(
        scratch.join("request.json"),
        serde_json::to_vec(options).map_err(io)?,
    )
    .map_err(io)?;
    process(
        engine,
        scratch,
        &[
            "-b",
            "--factory-startup",
            "--disable-autoexec",
            "-noaudio",
            "--python-exit-code",
            "1",
            "--python",
            "blender-tools.py",
            "--",
            "request.json",
        ],
        60,
        check,
    )
    .await?;
    fn bounded(scratch: &Path, name: &str, limit: u64) -> StudioResult<Vec<u8>> {
        #[cfg(unix)]
        {
            use rustix::fs::{open, Mode, OFlags};
            let fd = open(
                scratch.join(name),
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io)?;
            let file = std::fs::File::from(fd);
            if !file.metadata().map_err(io)?.is_file() {
                return Err(error("Blender returned a special file."));
            }
            let mut bytes = Vec::new();
            file.take(limit + 1).read_to_end(&mut bytes).map_err(io)?;
            if bytes.len() as u64 > limit {
                return Err(error("Blender returned an oversized file."));
            }
            Ok(bytes)
        }
        #[cfg(windows)]
        {
            cadre_daemon_support::win_fs::read_bounded(scratch, Path::new(name), limit).map_err(io)
        }
    }
    let output = bounded(scratch, "output.glb", LIMIT as u64)?;
    validate(&output)?;
    let thumbnail = bounded(scratch, "thumbnail.png", 512 * 1024)?;
    if thumbnail.len() < 24
        || &thumbnail[..8] != b"\x89PNG\r\n\x1a\n"
        || &thumbnail[12..16] != b"IHDR"
        || u32::from_be_bytes(thumbnail[16..20].try_into().unwrap()) > 512
        || u32::from_be_bytes(thumbnail[20..24].try_into().unwrap()) > 512
    {
        return Err(error("Blender returned an invalid thumbnail."));
    }
    let report: Value =
        serde_json::from_slice(&bounded(scratch, "report.json", 4096)?).map_err(io)?;
    check()?;
    Ok((output, thumbnail, report))
}

#[cfg(not(any(unix, windows)))]
pub async fn run(
    _: &Path,
    _: &Path,
    _: &[u8],
    _: &Value,
    _: &(dyn Fn() -> StudioResult<()> + Send + Sync),
) -> StudioResult<(Vec<u8>, Vec<u8>, Value)> {
    Err(error(
        "Fixed Blender tools currently require macOS or Windows.",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    fn glb(document: Value) -> Vec<u8> {
        let mut bytes = serde_json::to_vec(&document).unwrap();
        while !bytes.len().is_multiple_of(4) {
            bytes.push(b' ');
        }
        let mut out = b"glTF".to_vec();
        out.extend(2u32.to_le_bytes());
        out.extend(((bytes.len() + 20) as u32).to_le_bytes());
        out.extend((bytes.len() as u32).to_le_bytes());
        out.extend(0x4e4f534au32.to_le_bytes());
        out.extend(bytes);
        out
    }
    #[test]
    fn staged_helper_matches_the_exact_plugin_source() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../blender-tools.py");
        match std::fs::read_to_string(source) {
            Ok(script) => assert_eq!(HELPER, script, "Rebuild after changing the plugin helper."),
            Err(_) => {
                assert!(HELPER.is_empty());
                eprintln!(
                    "SKIPPED helper comparison: plugins/ was not checked out; no helper was checked."
                );
            }
        }
    }
    fn static_model() -> Vec<u8> {
        glb(json!({"asset":{"version":"2.0"},"nodes":[{"mesh":0}],"meshes":[{"primitives":[{}]}]}))
    }
    #[test]
    fn refuses_external_animated_rigged_and_extended_inputs() {
        validate(&static_model()).unwrap();
        for (key, value) in [
            ("buffers", json!([{"uri":"https://example.com/private"}])),
            ("skins", json!([{}])),
            (
                "meshes",
                json!([{"primitives":[{"targets":[{"POSITION":0}]}]}]),
            ),
            ("animations", json!([{}])),
            ("extensionsUsed", json!(["KHR_draco_mesh_compression"])),
        ] {
            let mut doc = json!({"asset":{"version":"2.0"},"meshes":[{}]});
            doc[key] = value;
            assert!(validate(&glb(doc)).is_err(), "{key}");
        }
        let mut bad = static_model();
        bad[8] = 0;
        assert!(validate(&bad).is_err());
    }
    #[test]
    fn options_are_fixed_and_numeric() {
        assert!(options(&json!({"operation":"script","script":"os.system(...)"})).is_err());
        assert!(options(&json!({"operation":"simplify","triangles":11})).is_err());
        assert!(options(&json!({"operation":"fit","height":1,"turn":45})).is_err());
        assert_eq!(
            options(&json!({"operation":"repair","script":"ignored"})).unwrap(),
            json!({"operation":"repair"})
        );
        assert_eq!(
            options(&json!({"operation":"fit","height":1,"turn":90})).unwrap()["turn"],
            90
        );
        assert!(version(b"Blender 4.2.0\nBuild foo").is_ok());
        assert!(version(b"Blender 5.2.1\n").is_ok());
        assert!(version(b"Blender 4.1.9\n").is_err());
        assert!(version(b"Blender 6.0.0\n").is_err());
        assert!(version(b"Blender 5.invalid\n").is_err());
    }
    #[test]
    fn snapshots_refuse_links_traversal_and_special_files() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("assets")).unwrap();
        std::fs::write(root.path().join("assets/a.glb"), static_model()).unwrap();
        assert_eq!(
            snapshot(root.path(), "assets/a.glb").unwrap(),
            static_model()
        );
        symlink(
            root.path().join("assets/a.glb"),
            root.path().join("assets/link.glb"),
        )
        .unwrap();
        assert!(snapshot(root.path(), "assets/link.glb").is_err());
        symlink(outside.path(), root.path().join("assets/out")).unwrap();
        assert!(snapshot(root.path(), "assets/out/a.glb").is_err());
        assert!(snapshot(root.path(), "assets/../assets/a.glb").is_err());
        assert!(snapshot(root.path(), "/assets/a.glb").is_err());
    }
    #[tokio::test]
    async fn fixed_job_uses_a_private_snapshot_and_scrubbed_environment() {
        let scratch = tempfile::tempdir().unwrap();
        // Executing a freshly written fixture can fail with ETXTBSY on Linux while a concurrent
        // fork holds its writable descriptor.
        let engine =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src/blender_tools/fixtures/fixed-job.py");
        assert_eq!(
            probe(&engine, scratch.path(), &|| Ok(())).await.unwrap(),
            "Blender 4.5.0"
        );
        let (output, _, _) = run(
            &engine,
            scratch.path(),
            &static_model(),
            &options(&json!({"operation":"repair"})).unwrap(),
            &|| Ok(()),
        )
        .await
        .unwrap();
        assert_eq!(output, static_model());
    }
    #[tokio::test]
    async fn process_output_and_cancellation_are_bounded() {
        let scratch = tempfile::tempdir().unwrap();
        // Run /usr/bin/python3 directly instead of a freshly written executable script to avoid
        // concurrent-fork ETXTBSY races on Linux while sibling test threads spawn processes.
        let python = Path::new("/usr/bin/python3");
        let output_err = process(
            python,
            scratch.path(),
            &["-c", "print('x'*70000)"],
            10,
            &|| Ok(()),
        )
        .await
        .unwrap_err();
        assert!(
            output_err.message.contains("output limit"),
            "unexpected error: {}",
            output_err.message
        );
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let check = || {
            if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 2 {
                Err(error("cancelled"))
            } else {
                Ok(())
            }
        };
        let start = Instant::now();
        let cancel_err = process(
            python,
            scratch.path(),
            &["-c", "import time; time.sleep(10)"],
            10,
            &check,
        )
        .await
        .unwrap_err();
        assert!(
            cancel_err.message.contains("cancelled"),
            "unexpected error: {}",
            cancel_err.message
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    fn triangle_glb() -> Vec<u8> {
        let positions: [f32; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let mut bin = Vec::with_capacity(36);
        for value in positions {
            bin.extend_from_slice(&value.to_le_bytes());
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": bin.len() }],
            "accessors": [{
                "bufferView": 0,
                "componentType": 5126,
                "count": 3,
                "type": "VEC3",
                "min": [0.0, 0.0, 0.0],
                "max": [1.0, 1.0, 0.0]
            }]
        });
        let mut json_bytes = serde_json::to_vec(&doc).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4e4f534au32.to_le_bytes());
        out.extend_from_slice(&json_bytes);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004e4942u32.to_le_bytes());
        out.extend_from_slice(&bin);
        out
    }

    #[test]
    fn windows_snapshot_reads_valid_glb_and_refuses_junctions_and_traversal() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let model = triangle_glb();
        std::fs::create_dir_all(root.path().join("assets")).unwrap();
        std::fs::write(root.path().join("assets/crate.glb"), &model).unwrap();
        std::fs::write(outside.path().join("escape.glb"), &model).unwrap();
        assert_eq!(snapshot(root.path(), "assets/crate.glb").unwrap(), model);
        assert!(snapshot(root.path(), "../escape.glb").is_err());
        assert!(snapshot(root.path(), "assets\\crate.glb").is_err());
        let junction = root.path().join("assets").join("linked");
        let status = cadre_process::command("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                junction.to_str().unwrap(),
                outside.path().to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(snapshot(root.path(), "assets/linked/escape.glb").is_err());
        assert!(version(b"Blender 5.2.1 LTS\n").is_ok());
    }

    #[tokio::test]
    async fn windows_real_blender_probe_run_and_editor_convert_when_installed() {
        let mut candidates = programs::default_windows_installs()
            .into_iter()
            .map(|(path, _)| path)
            .collect::<Vec<_>>();
        candidates.push(PathBuf::from(
            r"D:\Blender\blender-5.2.1-windows-x64\blender.exe",
        ));
        let Some(engine) = candidates.into_iter().find(|p| p.is_file()) else {
            eprintln!("SKIPPED live Windows Blender test: no local blender.exe installed.");
            return;
        };
        let scratch = tempfile::tempdir().unwrap();
        let ver = probe(&engine, scratch.path(), &|| Ok(())).await.unwrap();
        assert!(ver.starts_with("Blender "), "unexpected version: {ver}");
        if HELPER.is_empty() {
            eprintln!("SKIPPED live Windows Blender run: plugins/ not checked out.");
            return;
        }
        let model = triangle_glb();
        let run_dir = tempfile::tempdir().unwrap();
        let (out_glb, thumb, report) = run(
            &engine,
            run_dir.path(),
            &model,
            &options(&json!({"operation":"repair"})).unwrap(),
            &|| Ok(()),
        )
        .await
        .unwrap();
        validate(&out_glb).unwrap();
        assert_eq!(&thumb[..8], b"\x89PNG\r\n\x1a\n");
        assert!(report.is_object());

        let edit_dir = tempfile::tempdir().unwrap();
        let (blend_bytes, create_report) =
            editors::convert(&engine, edit_dir.path(), &model, false, &|| Ok(()))
                .await
                .unwrap();
        assert!(blend_bytes.starts_with(b"BLENDER"));
        assert!(create_report.is_object());

        let export_dir = tempfile::tempdir().unwrap();
        let (exported_glb, export_report) =
            editors::convert(&engine, export_dir.path(), &blend_bytes, true, &|| Ok(()))
                .await
                .unwrap();
        validate(&exported_glb).unwrap();
        assert!(export_report.is_object());
    }
}
