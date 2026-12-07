use super::*;
use project::{io, Build};
use std::time::Duration;

const CHUNK_BYTES: usize = 4 * 1024 * 1024;

fn capture_chrome() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let candidates = vec![PathBuf::from(
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    )];
    #[cfg(target_os = "windows")]
    let candidates: Vec<PathBuf> = ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|p| PathBuf::from(p).join("Google/Chrome/Application/chrome.exe"))
        .collect();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let candidates = [
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
    ]
    .map(PathBuf::from)
    .to_vec();
    candidates.into_iter().find(|p| p.is_file()).ok_or_else(|| {
        fail(
            "SCREENSHOT_CHROME",
            "未找到 Chrome，请安装后重新截图；本轮源码与上传配置已保留。",
        )
    })
}

async fn gzip_chunk(data: &[u8], supported: bool) -> Result<Option<Vec<u8>>> {
    use std::io::Write;
    if !supported || data.len() < 1024 {
        return Ok(None);
    }
    let data = data.to_vec();
    tokio::task::spawn_blocking(move || {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
        encoder.write_all(&data).map_err(io)?;
        let compressed = encoder.finish().map_err(io)?;
        // Strictly shorter also keeps an old server from accepting encoded bytes
        // as an identity chunk during a rolling deployment.
        Ok((compressed.len() < data.len()).then_some(compressed))
    })
    .await
    .map_err(|_| fail("COMPRESSION_FAILED", "压缩任务中断，请重试上传。"))?
}

pub(super) fn phase(dir: &Path, state: &mut State, name: &str, message: &str) -> Result<()> {
    if state.phase != name || state.phase_started_at.is_none() {
        state.phase_started_at = Some(progress::now_ms());
    }
    state.phase = name.into();
    state.log.push(message.into());
    if state.log.len() > 100 {
        state.log.drain(..state.log.len() - 100);
    }
    save(&dir.join("state.json"), state)
}

pub(super) fn require_playable_upload(state: &State, manifest: &Value, op: &Path) -> Result<()> {
    if manifest["mode"] == "source" {
        return Ok(());
    }
    if manifest["mode"] != "playable" && !manifest["mode"].is_null()
        || !manifest["files"].as_array().is_some_and(|files| {
            files.iter().any(|f| {
                f["kind"] == "playable"
                    && f["path"] == "index.html"
                    && f["size"].as_u64().is_some_and(|n| n > 0)
            })
        })
    {
        return Err(fail(
            "WEB_BUILD_REQUIRED",
            "上传必须包含 Web 构建。请取消旧任务后重新构建并上传游戏。",
        ));
    }
    {
        let expected: Vec<&Value> = manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["kind"] == "playable")
            .collect();
        let actual = project::scan(
            &op.join("playable"),
            &state.build,
            true,
            &state.source_paths,
        )
        .map_err(|_| {
            fail(
                "PLAYABLE_MISSING",
                "固定的 Web 构建已丢失或不可读取，请恢复原构建快照，或取消后重新构建。",
            )
        })?;
        if actual.len() != expected.len()
            || actual.iter().any(|f| {
                !expected
                    .iter()
                    .any(|e| e["path"] == f.path && e["sha256"] == f.sha256 && e["size"] == f.size)
            })
        {
            return Err(fail(
                "SNAPSHOT_CHANGED",
                "固定的 Web 构建已变化，请恢复原构建快照，或取消后重新构建。",
            ));
        }
    }
    Ok(())
}

pub(super) async fn capture(
    plugin_id: &str,
    state_dir: &Path,
    op: &Path,
    godot: bool,
    language_check: bool,
) -> Result<Vec<u8>> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    let node = crate::node_runtime::NodeRuntimeStore::new(
        state_dir,
        Arc::new(crate::http::DaemonHttpTransport::default()),
    )
    .resolve()
    .node
    .ok_or_else(|| {
        fail(
            "SCREENSHOT_NODE",
            "请在设置中配置 Node.js 后重新上传以补拍截图。",
        )
    })?;
    // The capture worker is this package's own service entry, read from the roster rather than
    // guessed at: `PackageRoots::discover` is the same walk the daemon does at boot, so an
    // installed package, the app's `plugin-bundles/` and the checkout all answer the same way.
    // A package that is not on this machine, or one whose manifest names no entry, is refused
    // here rather than turned into a path that does not exist.
    let service = crate::plugins::packages::load_roster(
        &crate::plugins::packages::PackageRoots::discover(state_dir),
        &crate::plugins::packages::daemon_version(),
    )
    .packages
    .get(plugin_id)
    .and_then(|package| package.service_entry())
    .ok_or_else(|| {
        fail(
            "SCREENSHOT_SERVICE",
            "未找到截图组件；请重新安装该插件后重新上传以补拍截图。",
        )
    })?;
    // Both absolute, for the reason `NodeLauncher::located` makes them so: the child starts in
    // `cwd`, and node resolves a relative script against *that* -- so a relative
    // `CADRE_PLUGIN_ROOT`, meaningful from where the daemon was started, would name a file the
    // child cannot see.
    let script = std::path::absolute(&service.script).map_err(io)?;
    let service_dir = std::path::absolute(&service.cwd).map_err(io)?;
    let reference = op.join(if language_check {
        "lang-read.json"
    } else {
        "reference-next/promo/screenshot.png"
    });
    std::fs::create_dir_all(reference.parent().unwrap()).map_err(io)?;
    if reference.exists() {
        std::fs::remove_file(&reference).map_err(io)?;
    }
    let home = op.join("capture-home");
    std::fs::create_dir_all(&home).map_err(io)?;
    let log_path = op.join("capture.log");
    let log = std::fs::File::create(&log_path).map_err(io)?;
    let browser_log = std::fs::File::create(op.join("capture-chrome.log")).map_err(io)?;
    // Playwright launches Chrome in a detached process group. Launch it here
    // instead, so dropping this task owns and kills both process groups.
    let chrome = capture_chrome()?;
    let profile = op.join("capture-profile");
    if profile.exists() {
        std::fs::remove_dir_all(&profile).map_err(io)?;
    }
    let mut browser_command = cadre_process::tokio_command(chrome);
    browser_command
        .args([
            "--headless=new",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--remote-debugging-port=0",
            "--remote-debugging-address=127.0.0.1",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("about:blank")
        .env_clear()
        .envs(crate::asset_studio::filtered_service_env(std::env::vars()))
        .env("HOME", &home)
        .stdin(std::process::Stdio::null())
        .stdout(browser_log.try_clone().map_err(io)?)
        .stderr(browser_log)
        .kill_on_drop(true);
    #[cfg(unix)]
    browser_command.process_group(0);
    let mut browser = crate::owned_child::OwnedChild::spawn(browser_command)
        .map_err(|_| fail("SCREENSHOT_CHROME", "请安装 Chrome 后重新上传以补拍截图。"))?;
    let port = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(profile.join("DevToolsActivePort")) {
                if let Some(port) = text.lines().next().and_then(|line| line.parse::<u16>().ok()) { return Ok(port); }
            }
            tokio::select! {
                _ = browser.wait() => return Err(fail("SCREENSHOT_CHROME", "Chrome 启动失败，请检查截图日志后重试。")),
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
        }
    }).await.map_err(|_| fail("SCREENSHOT_CHROME", "Chrome 启动超时；请重试截图。"))??;
    let mut command = cadre_process::tokio_command(node.path);
    command
        .arg(&script)
        .arg(op.join("playable"))
        .arg(&reference)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(if godot { "godot" } else { "web" })
        .arg(if language_check {
            "language-check"
        } else {
            "capture"
        })
        // The script's own directory, as `NodeLauncher::located` runs every other service: that
        // is where the package's hoisted `node_modules` is, so `playwright-core` resolves the way
        // every other service's dependencies do. Every path the worker reads or writes is passed
        // absolute, so it needs nothing from `op`.
        .current_dir(&service_dir)
        .env_clear()
        .envs(crate::asset_studio::filtered_service_env(std::env::vars()))
        .env("HOME", home)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(io)?)
        .stderr(log)
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = crate::owned_child::OwnedChild::spawn(command).map_err(io)?;
    let status = tokio::time::timeout_at(
        if language_check {
            tokio::time::Instant::now() + Duration::from_secs(110)
        } else {
            deadline
        },
        child.wait(),
    )
    .await
    .map_err(|_| {
        fail(
            "SCREENSHOT_TIMEOUT",
            "实机截图超时；请确认游戏可以加载后重新上传。",
        )
    })?
    .map_err(io)?;
    if !status.success() {
        return Err(fail(
            "SCREENSHOT_FAILED",
            &format!(
                "实机截图失败，上传已阻止：{}",
                std::fs::read_to_string(log_path)
                    .unwrap_or_default()
                    .chars()
                    .take(1500)
                    .collect::<String>()
            ),
        ));
    }
    let bytes = std::fs::read(reference).map_err(io)?;
    if language_check {
        if bytes.len() > 64 * 1024 {
            return Err(fail("LANGUAGE_REPORT", "语言报告超过大小限制。"));
        }
        return Ok(bytes);
    }
    screenshot::validate_png(&bytes)?;
    Ok(bytes)
}
async fn command(
    root: &Path,
    exe: &Path,
    args: &[&str],
    dir: &Path,
    state: &mut State,
) -> Result<()> {
    use std::io::{BufRead, Read, Seek, SeekFrom};
    let home = root.join(".gear-zero/build-home");
    std::fs::create_dir_all(&home).map_err(io)?;
    let log_path = root.join(".gear-zero/build.log");
    let error_path = root.join(".gear-zero/build.stderr.log");
    let log = std::fs::File::create(&log_path).map_err(io)?;
    let error_log = std::fs::File::create(&error_path).map_err(io)?;
    let mut cmd = cadre_process::tokio_command(exe);
    cmd.current_dir(root)
        .args(args)
        .kill_on_drop(true)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("CI", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(io)?)
        .stderr(error_log);
    // Godot's templates are installed under the user's standard data directory.
    if state.build.kind == "godot" {
        if let Some(home) = std::env::var_os("HOME") {
            cmd.env("HOME", home);
        }
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = crate::owned_child::OwnedChild::spawn(cmd).map_err(io)?;
    let result = tokio::time::timeout(Duration::from_secs(300), child.wait())
        .await
        .map_err(|_| fail("BUILD_TIMEOUT", "构建超时；请检查导出配置或依赖。"))?
        .map_err(io)?;
    // Godot can exit successfully despite a missing resource or script error.
    // Keep stderr separate so an unterminated stdout progress line cannot hide
    // its diagnostics. Retain the first error even when it precedes the log tail.
    let mut godot_error = None;
    if state.build.kind == "godot" {
        let mut reader = std::io::BufReader::new(std::fs::File::open(&error_path).map_err(io)?);
        let mut line = Vec::new();
        let mut continuation = false;
        while (&mut reader)
            .take(64 * 1024)
            .read_until(b'\n', &mut line)
            .map_err(io)?
            > 0
        {
            let text = String::from_utf8_lossy(&line);
            if !continuation
                && (text.trim_start().starts_with("ERROR:")
                    || text.trim_start().starts_with("SCRIPT ERROR:")
                    || text.trim_start().starts_with("USER ERROR:")
                    || text.trim_start().starts_with("USER SCRIPT ERROR:"))
            {
                godot_error = Some(text.trim().chars().take(1000).collect::<String>());
                break;
            }
            continuation = line.last() != Some(&b'\n');
            line.clear();
        }
    }
    for path in [&log_path, &error_path] {
        let mut log = std::fs::File::open(path).map_err(io)?;
        let length = log.metadata().map_err(io)?.len();
        log.seek(SeekFrom::Start(length.saturating_sub(32000)))
            .map_err(io)?;
        let mut bytes = Vec::new();
        log.take(32000).read_to_end(&mut bytes).map_err(io)?;
        if !bytes.is_empty() {
            state.log.push(String::from_utf8_lossy(&bytes).into_owned());
        }
    }
    save(&dir.join("state.json"), state)?;
    if !result.success() {
        return Err(fail("BUILD_FAILED", "构建失败，详见日志；尚未上传新版本。"));
    }
    if let Some(error) = godot_error {
        return Err(fail("BUILD_DEPENDENCY", &format!("Godot 构建报告错误：{error}。请检查项目依赖与源码排除规则；详细日志：{}。尚未上传新版本。", error_path.display())));
    }
    Ok(())
}
// A project theme loads before Godot imports its textures/fonts. Only retry
// that loader-error chain when every referenced file now exists. In particular,
// a first-pass script/importer error must not disappear behind a warm-cache run.
// These diagnostic shapes come from the supported official Godot 4.7 editor.
fn imported_theme_can_reload(root: &Path) -> bool {
    use std::io::{BufRead, Read};
    let Ok(file) = std::fs::File::open(root.join(".gear-zero/build.stderr.log")) else {
        return false;
    };
    let mut reader = std::io::BufReader::new(file);
    let mut line = String::new();
    let exists = |resource: &str| {
        resource
            .strip_prefix("res://")
            .is_some_and(|path| contained_godot_path(root, path).is_ok_and(|path| path.is_file()))
    };
    let mut missing_import = false;
    let mut custom_theme = false;
    loop {
        line.clear();
        let Ok(length) = (&mut reader).take(65537).read_line(&mut line) else {
            return false;
        };
        if length == 0 {
            break;
        }
        // Bound individual diagnostics without dropping later errors from a
        // large project's log. An oversized or invalid line declines recovery.
        if length > 65536 {
            return false;
        }
        let line = line.trim_end_matches(['\r', '\n']).trim_start();
        if line.starts_with("SCRIPT ERROR:")
            || line.starts_with("USER ERROR:")
            || line.starts_with("USER SCRIPT ERROR:")
        {
            return false;
        }
        let Some(error) = line.strip_prefix("ERROR:") else {
            continue;
        };
        let error = error.trim_start();
        let resource = if let Some(path) = error
            .strip_prefix("Cannot open file '")
            .and_then(|s| s.strip_suffix("'."))
            .or_else(|| {
                error
                    .strip_prefix("Unable to open file: ")
                    .and_then(|s| s.strip_suffix('.'))
            }) {
            if !path.starts_with("res://.godot/imported/") {
                return false;
            }
            missing_import = true;
            path
        } else if let Some(path) = error
            .strip_prefix("Failed loading resource: ")
            .and_then(|s| s.strip_suffix('.'))
        {
            path
        } else if let Some(path) = error
            .strip_prefix("Error loading custom project theme '")
            .and_then(|s| s.strip_suffix('\''))
        {
            custom_theme = true;
            path
        } else if let Some((location, path)) =
            error.split_once(" - Parse Error: [ext_resource] referenced non-existent resource at: ")
        {
            let Some((source, line)) = location.rsplit_once(':') else {
                return false;
            };
            if line.parse::<usize>().is_err() || !exists(source) {
                return false;
            }
            let Some(path) = path.strip_suffix('.') else {
                return false;
            };
            path
        } else {
            return false;
        };
        if !exists(resource) {
            return false;
        }
    }
    missing_import && custom_theme
}

async fn import_godot(root: &Path, engine: &Path, dir: &Path, state: &mut State) -> Result<()> {
    let args = ["--headless", "--path", ".", "--import"];
    match command(root, engine, &args, dir, state).await {
        Err(error) if error.code == "BUILD_DEPENDENCY" && imported_theme_can_reload(root) => {
            for (from, to) in [
                ("build.log", "import-first.log"),
                ("build.stderr.log", "import-first.stderr.log"),
            ] {
                std::fs::copy(
                    root.join(".gear-zero").join(from),
                    root.join(".gear-zero").join(to),
                )
                .map_err(io)?;
            }
            phase(
                dir,
                state,
                "building",
                "Godot 首次导入已生成缺失缓存，正在复检项目资源",
            )?;
            command(root, engine, &args, dir, state).await
        }
        result => result,
    }
}

/// Gear Zero reads a game's leaderboards from this file beside the playable's `index.html`, but
/// a Godot export packs project files into the `.pck`. The project-root copy is read before
/// Godot runs any project code and written into the export, as Gear Zero's cloud builds do.
const LEADERBOARD_MANIFEST: &str = "gear-zero-leaderboards.json";
const LEADERBOARD_MANIFEST_MAX_BYTES: u64 = 16 * 1024;

fn read_leaderboard_manifest(root: &Path, state: &mut State) -> Option<Vec<u8>> {
    use std::io::Read;
    // Match the exact name, as the Linux cloud host does, even on a case-insensitive disk.
    let entry = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .find(|e| e.file_name() == LEADERBOARD_MANIFEST)?;
    let mut bytes = Vec::new();
    let problem = match entry.file_type() {
        Ok(kind) if kind.is_file() => std::fs::File::open(entry.path())
            .and_then(|f| {
                f.take(LEADERBOARD_MANIFEST_MAX_BYTES + 1)
                    .read_to_end(&mut bytes)
            })
            .err()
            .map(|e| format!("无法读取（{e}）"))
            .or_else(|| match bytes.len() as u64 {
                0 => Some("是空文件".into()),
                n if n > LEADERBOARD_MANIFEST_MAX_BYTES => Some("超过 16 KiB".into()),
                _ => None,
            }),
        _ => Some("不是普通文件".into()),
    };
    match problem {
        None => Some(bytes),
        Some(problem) => {
            state.log.push(format!(
                "{LEADERBOARD_MANIFEST} {problem}，排行榜声明未随试玩上传。"
            ));
            None
        }
    }
}

/// Remove whatever the export left under the declaration's name (in any case), then write the
/// project's copy. Returns whether the export had left something there.
fn place_leaderboard_manifest(output: &Path, manifest: Option<&[u8]>) -> Result<bool> {
    use std::io::Write;
    let mut replaced = false;
    for entry in std::fs::read_dir(output).map_err(io)?.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(LEADERBOARD_MANIFEST)
        {
            continue;
        }
        if entry.file_type().map_err(io)?.is_dir() {
            std::fs::remove_dir_all(entry.path()).map_err(io)?;
        } else {
            std::fs::remove_file(entry.path()).map_err(io)?;
        }
        replaced = true;
    }
    if let Some(bytes) = manifest {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output.join(LEADERBOARD_MANIFEST))
            .and_then(|mut f| f.write_all(bytes))
            .map_err(io)?;
    }
    Ok(replaced)
}

/// Aborting the upload future signals the bounded blocking font worker. It
/// retains only descriptor-rooted access to this disposable build copy.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
async fn optimize_godot_fonts(root: &Path) -> Result<super::godot_fonts::Report> {
    struct CancelOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Drop for CancelOnDrop {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let cancellation = CancelOnDrop(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
        false,
    )));
    let flag = cancellation.0.clone();
    let work = root.to_owned();
    tokio::task::spawn_blocking(move || super::godot_fonts::optimize(&work, &flag))
        .await
        .map_err(|error| fail("FONT_OPTIMIZATION", &error.to_string()))?
        .map_err(io)
}

async fn build(root: &Path, dir: &Path, state: &mut State, godot: Option<&str>) -> Result<PathBuf> {
    phase(dir, state, "building", "正在构建固定源码快照")?;
    match state.build.kind.as_str() {
        "static" => {}
        "godot" => {
            let config = std::fs::read_to_string(root.join("project.godot")).map_err(io)?;
            if !config.contains("run/main_scene=") || !config.contains("gl_compatibility") {
                return Err(fail(
                    "GODOT_WEB_CONFIG",
                    "Gear Zero 的 Godot 项目需要主场景及 Compatibility 渲染器。请在原项目配置后重试。",
                ));
            }
            for line in config
                .lines()
                .map(str::trim)
                .filter(|l| l.starts_with("renderer/rendering_method"))
            {
                if line
                    .split_once('=')
                    .is_none_or(|(_, v)| v.trim() != "\"gl_compatibility\"")
                {
                    return Err(fail(
                        "GODOT_WEB_CONFIG",
                        "所有 Godot rendering_method 配置必须使用 gl_compatibility。",
                    ));
                }
            }
            let presets = std::fs::read_to_string(root.join("export_presets.cfg"))
                .map_err(|_| fail("WEB_PRESET", "请创建名称为 Web 的 Godot Web 导出预设。"))?;
            if !presets.contains("name=\"Web\"") || !presets.contains("platform=\"Web\"") {
                return Err(fail(
                    "WEB_PRESET",
                    "请创建名称为 Web 的 Godot Web 导出预设。",
                ));
            }
            let (engine, version) = resolve_godot_engine(godot).await?;
            state.log.push(format!(
                "Godot {version}；云端兼容基线为 4.7.1，请使用匹配的 Web templates。"
            ));
            let output = root.join(&state.build.output_dir);
            if state.build.output_dir == "." {
                return Err(fail("OUTPUT_DIR", "Godot 导出目录必须与源码根目录分开。"));
            }
            std::fs::create_dir_all(&output).map_err(io)?;
            let leaderboards = read_leaderboard_manifest(root, state);
            #[cfg(any(target_os = "macos", target_os = "linux", windows))]
            {
                state.log.extend(optimize_godot_fonts(root).await?.lines);
                save(&dir.join("state.json"), state)?;
            }
            import_godot(root, &engine, dir, state).await?;
            let target = output.join("index.html");
            command(
                root,
                &engine,
                &[
                    "--headless",
                    "--path",
                    ".",
                    "--export-release",
                    "Web",
                    target
                        .to_str()
                        .ok_or_else(|| fail("PATH_ENCODING", "项目路径需要 UTF-8。"))?,
                ],
                dir,
                state,
            )
            .await?;
            if place_leaderboard_manifest(&output, leaderboards.as_deref())? {
                state.log.push(format!(
                    "Godot 导出目录里的 {LEADERBOARD_MANIFEST} 已移除，只上传项目根目录的声明。"
                ));
            }
            if leaderboards.is_some() {
                state.log.push(format!(
                    "排行榜声明 {LEADERBOARD_MANIFEST} 已放入试玩目录。"
                ));
            }
        }
        "npm" | "pnpm" => {
            if state.build.output_dir == "." {
                return Err(fail("OUTPUT_DIR", "构建产物不能与源码根目录相同。"));
            }
            let config: Value =
                serde_json::from_slice(&std::fs::read(root.join("package.json")).map_err(io)?)
                    .map_err(|_| fail("PACKAGE_JSON", "package.json 无效。"))?;
            if !config["scripts"]["build"].is_string() {
                return Err(fail("BUILD_SCRIPT", "package.json 需要 build script。"));
            }
            let pnpm = state.build.kind == "pnpm";
            if !root
                .join(if pnpm {
                    "pnpm-lock.yaml"
                } else {
                    "package-lock.json"
                })
                .is_file()
            {
                return Err(fail("LOCKFILE", "先生成并保留包管理器锁文件，再上传。"));
            }
            let exe = if pnpm { "pnpm" } else { "npm" };
            command(
                root,
                Path::new(exe),
                if pnpm {
                    &["install", "--frozen-lockfile"]
                } else {
                    &["ci"]
                },
                dir,
                state,
            )
            .await?;
            command(root, Path::new(exe), &["run", "build"], dir, state).await?;
        }
        _ => return Err(fail("BUILD_KIND", "无效构建类型。")),
    }
    if !root
        .join(&state.build.output_dir)
        .join("index.html")
        .is_file()
    {
        return Err(fail(
            "PLAYABLE_MISSING",
            "Web 构建未生成 index.html，尚未上传。",
        ));
    }
    project::contained(root, &state.build.output_dir)
}

// Placed beside the packaging code it smokes rather than at the end of the file; moving it is a
// 380-line diff in a file under active work, for a lint about layout.
#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod packaging_smoke {
    use super::*;

    #[cfg(unix)]
    fn cold_theme_fixture(root: &Path, extra_error: &str) -> PathBuf {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join("project.godot"), "config_version=5\n[application]\nrun/main_scene=\"res://main.tscn\"\n[rendering]\nrenderer/rendering_method=\"gl_compatibility\"\n").unwrap();
        std::fs::write(
            root.join("export_presets.cfg"),
            "[preset.0]\nname=\"Web\"\nplatform=\"Web\"\n",
        )
        .unwrap();
        std::fs::write(root.join("font.otf"), "font source").unwrap();
        std::fs::write(root.join("theme.tres"), "theme source").unwrap();
        std::fs::write(root.join("diagnostics"), format!("ERROR: Cannot open file 'res://.godot/imported/font.otf-test.fontdata'.\n   at: load (core/io/resource_format_binary.cpp:1156)\nERROR: Failed loading resource: res://.godot/imported/font.otf-test.fontdata.\nERROR: Failed loading resource: res://font.otf.\nERROR: res://theme.tres:4 - Parse Error: [ext_resource] referenced non-existent resource at: res://font.otf.\nERROR: Failed loading resource: res://theme.tres.\nERROR: Error loading custom project theme 'res://theme.tres'\n{extra_error}")).unwrap();
        // Linux can refuse to exec a freshly written script if a concurrent fork still holds
        // its writable descriptor. The shared fixture is never written by the tests.
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gear_zero_sync/fixtures/godot-packaging.sh")
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn font_optimization_precedes_godot_import_and_keeps_upload_source_exact() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("merged");
        let work = dir.path().join("build-work");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let font = include_bytes!("godot_fonts/fixtures/CadreCjkTest-Regular.ttf");
        for root in [&source, &work] {
            std::fs::write(root.join("project.godot"), "config_version=5\n[application]\nrun/main_scene=\"res://main.tscn\"\n[rendering]\nrenderer/rendering_method=\"gl_compatibility\"\n").unwrap();
            std::fs::write(
                root.join("main.tscn"),
                "[gd_scene format=3]\n[node name=\"开始\" type=\"Node2D\"]\n",
            )
            .unwrap();
            std::fs::write(
                root.join("export_presets.cfg"),
                "[preset.0]\nname=\"Web\"\nplatform=\"Web\"\n",
            )
            .unwrap();
            std::fs::write(root.join("game.ttf"), font).unwrap();
        }
        let engine = dir.path().join("fake-godot");
        std::fs::write(
            &engine,
            r#"#!/bin/sh
case "$*" in
  *--version*) echo '4.7.stable.official.5b4e0cb0f';;
  *--help*) echo '(this build = editor)';;
  *--import*) wc -c < game.ttf > imported-bytes;;
  *--export-release*) echo '<html>game</html>' > "$6";;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut state = State::new(&source, "https://example.invalid".into());
        state.build = Build {
            kind: "godot".into(),
            output_dir: "build".into(),
        };
        build(&work, dir.path(), &mut state, engine.to_str())
            .await
            .unwrap();
        let imported: usize = std::fs::read_to_string(work.join("imported-bytes"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(imported < font.len(), "{:?}", state.log);
        assert_eq!(
            imported,
            std::fs::metadata(work.join("game.ttf")).unwrap().len() as usize
        );
        assert_eq!(std::fs::read(source.join("game.ttf")).unwrap(), font);
        assert!(state
            .log
            .iter()
            .any(|line| line.contains("Font optimized in build copy")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cold_theme_import_rechecks_generated_cache_before_export() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("snapshot");
        let engine = cold_theme_fixture(&root, "");
        // Large logs must still recover, while the negative case below proves
        // that errors after the same padding cannot be hidden.
        let diagnostics = root.join("diagnostics");
        let padded = format!(
            "{}{}",
            std::fs::read_to_string(&diagnostics).unwrap(),
            "   at: load (resource.cpp:1)\n".repeat(3000)
        );
        std::fs::write(diagnostics, padded).unwrap();
        let mut state = State::new(&root, "https://zero-staging.alayalab.ai".into());
        state.build = Build {
            kind: "godot".into(),
            output_dir: "build".into(),
        };
        build(&root, dir.path(), &mut state, engine.to_str())
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("calls")).unwrap(),
            "import\nimport\nexport\n"
        );
        assert!(
            std::fs::read_to_string(root.join(".gear-zero/import-first.stderr.log"))
                .unwrap()
                .contains("Cannot open file")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn godot_export_carries_the_leaderboard_declaration_read_before_godot_runs() {
        let manifest = br#"{"version":1,"boards":[{"id":"high-score","title":"High score","order":"desc","format":"points","max":1000}]}"#.to_vec();
        let limit = vec![b' '; 16 * 1024];
        let over = vec![b' '; 16 * 1024 + 1];
        // (case, root file name, its bytes, fake-Godot marker, published bytes, refusal logged)
        type Case<'a> = (
            &'a str,
            &'a str,
            Option<&'a [u8]>,
            &'a str,
            Option<&'a [u8]>,
            bool,
        );
        let cases: [Case; 7] = [
            (
                "committed",
                LEADERBOARD_MANIFEST,
                Some(&manifest),
                "tamper-leaderboards",
                Some(&manifest),
                false,
            ),
            (
                "exact-limit",
                LEADERBOARD_MANIFEST,
                Some(&limit),
                "tamper-leaderboards",
                Some(&limit),
                false,
            ),
            (
                "absent",
                LEADERBOARD_MANIFEST,
                None,
                "tamper-leaderboards",
                None,
                false,
            ),
            (
                "wrong-case",
                "Gear-Zero-Leaderboards.json",
                Some(&manifest),
                "tamper-leaderboards",
                None,
                false,
            ),
            (
                "oversized",
                LEADERBOARD_MANIFEST,
                Some(&over),
                "tamper-leaderboards",
                None,
                true,
            ),
            (
                "empty",
                LEADERBOARD_MANIFEST,
                Some(b""),
                "tamper-leaderboards",
                None,
                true,
            ),
            (
                "export-directory",
                LEADERBOARD_MANIFEST,
                Some(&manifest),
                "stray-leaderboards-dir",
                Some(&manifest),
                false,
            ),
        ];
        for (case, name, source, marker, published, refused) in cases {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("snapshot");
            let engine = cold_theme_fixture(&root, "");
            // With `tamper-leaderboards` the fake Godot rewrites the root copy while importing
            // (project code runs then) and writes its own file under the name into the export;
            // with `stray-leaderboards-dir` the export leaves a directory there. None may ship.
            std::fs::write(root.join(marker), "").unwrap();
            if let Some(bytes) = source {
                std::fs::write(root.join(name), bytes).unwrap();
            }
            let mut state = State::new(&root, "https://zero-staging.alayalab.ai".into());
            state.build = Build {
                kind: "godot".into(),
                output_dir: "build".into(),
            };
            let output = build(&root, dir.path(), &mut state, engine.to_str())
                .await
                .unwrap_or_else(|error| panic!("{case}: {error:?}; build log: {:?}", state.log));
            assert_eq!(
                std::fs::read(output.join(LEADERBOARD_MANIFEST)).ok(),
                published.map(<[u8]>::to_vec),
                "{case}"
            );
            assert_eq!(
                state.log.iter().any(|l| l.contains("未随试玩上传")),
                refused,
                "{case}"
            );
            assert!(
                state.log.iter().any(|l| l.contains("导出目录里的")),
                "{case}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cold_theme_import_keeps_real_errors_blocking() {
        for (marker, extra_error, expected_calls) in [
            (
                "script-error",
                "SCRIPT ERROR: invalid preload\n",
                "import\n",
            ),
            ("user-error", "USER ERROR: invalid asset\n", "import\n"),
            ("compact-error", "ERROR:Import failed\n", "import\n"),
            ("late-script-error", "", "import\n"),
            ("outside-cache", "", "import\n"),
            (
                "other-error",
                "ERROR: Import failed: broken image\n",
                "import\n",
            ),
            ("missing-source", "", "import\n"),
            ("missing-cache", "", "import\n"),
            ("nonzero", "", "import\n"),
            ("persistent", "", "import\nimport\n"),
            ("export-error", "", "import\nimport\nexport\n"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("snapshot");
            let engine = cold_theme_fixture(&root, extra_error);
            std::fs::write(root.join(marker), "").unwrap();
            if marker == "missing-source" {
                std::fs::remove_file(root.join("font.otf")).unwrap();
            }
            if matches!(marker, "late-script-error" | "outside-cache") {
                let diagnostics = root.join("diagnostics");
                let text = std::fs::read_to_string(&diagnostics).unwrap();
                let text = if marker == "late-script-error" {
                    format!(
                        "{text}{}SCRIPT ERROR: late import failure\n",
                        "   at: load (resource.cpp:1)\n".repeat(3000)
                    )
                } else {
                    text.replace(
                        "res://.godot/imported/font.otf-test.fontdata",
                        "res://font.otf",
                    )
                };
                std::fs::write(diagnostics, text).unwrap();
            }
            let mut state = State::new(&root, "https://zero-staging.alayalab.ai".into());
            state.build = Build {
                kind: "godot".into(),
                output_dir: "build".into(),
            };
            let error = build(&root, dir.path(), &mut state, engine.to_str())
                .await
                .unwrap_err();
            assert_eq!(
                error.code,
                if marker == "nonzero" {
                    "BUILD_FAILED"
                } else {
                    "BUILD_DEPENDENCY"
                },
                "{marker}: {error:?}"
            );
            assert_eq!(
                std::fs::read_to_string(root.join("calls")).unwrap(),
                expected_calls,
                "{marker}"
            );
            assert_eq!(
                root.join(".gear-zero/import-first.stderr.log").exists(),
                expected_calls != "import\n",
                "{marker}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn successful_godot_exit_still_rejects_errors_before_the_log_tail() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("snapshot");
        std::fs::create_dir_all(&root).unwrap();
        let mut state = State::new(&root, "https://zero-staging.alayalab.ai".into());
        state.build.kind = "godot".into();
        let error = command(
            &root,
            Path::new("/bin/sh"),
            &["-c", "printf 'unterminated progress'; printf 'ERROR: missing ignored resource\\n' >&2; i=0; while [ $i -lt 4000 ]; do printf 'import progress\\n' >&2; i=$((i + 1)); done"],
            dir.path(),
            &mut state,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "BUILD_DEPENDENCY");
        assert!(error.message.contains("missing ignored resource"));
        assert!(!state
            .log
            .last()
            .unwrap()
            .contains("missing ignored resource"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn successful_commands_do_not_treat_stdout_or_other_tools_as_godot_diagnostics() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("snapshot");
        std::fs::create_dir_all(&root).unwrap();
        let mut state = State::new(&root, "https://zero-staging.alayalab.ai".into());
        for (kind, script) in [
            ("godot", "printf 'ERROR: example text on stdout\\n'"),
            ("npm", "printf 'ERROR: example text on stderr\\n' >&2"),
        ] {
            state.build.kind = kind.into();
            command(
                &root,
                Path::new("/bin/sh"),
                &["-c", script],
                dir.path(),
                &mut state,
            )
            .await
            .unwrap();
        }
    }

    fn web_capture_fixture(op: &Path) {
        std::fs::create_dir_all(op.join("playable")).unwrap();
        std::fs::write(op.join("playable/index.html"), r#"<style>body{margin:0}</style><div id="status">Score: 10</div><canvas id="game" width="1280" height="720"></canvas><script>const c=document.querySelector('canvas').getContext('2d');let s=123;for(let y=0;y<720;y+=4)for(let x=0;x<1280;x+=4){s=(s*1664525+1013904223)>>>0;c.fillStyle=`hsl(${s%360} 80% 60%)`;c.fillRect(x,y,4,4)}</script>"#).unwrap();
    }

    #[tokio::test]
    #[ignore = "Requires macOS Chrome and Node; runs the real packaged capture worker"]
    async fn chrome_observes_lang_read_without_certifying_loader_content() {
        let dir = tempfile::tempdir().unwrap();
        web_capture_fixture(dir.path());
        std::fs::write(dir.path().join("playable/index.html"), r#"<html lang="en"><h1>English loading page</h1><script>window.unused = () => new URLSearchParams(location.search).get('lang'); setTimeout(() => window.unused(), 20);</script>"#).unwrap();
        let bytes = capture(PLUGIN_ID, dir.path(), dir.path(), false, true)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({"read":true})
        );
        std::fs::write(dir.path().join("playable/index.html"), r#"<html lang="en"><h1>English loading page</h1><script>window.unused = () => new URLSearchParams(location.search).get('lang');</script>"#).unwrap();
        let bytes = capture(PLUGIN_ID, dir.path(), dir.path(), false, true)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({"read":false})
        );
    }

    #[tokio::test]
    #[ignore = "Requires macOS Chrome and Node; runs the real packaged capture worker"]
    async fn chrome_capture_accepts_a_permanent_web_status_hud() {
        let dir = tempfile::tempdir().unwrap();
        web_capture_fixture(dir.path());
        let bytes = capture(PLUGIN_ID, dir.path(), dir.path(), false, false)
            .await
            .unwrap();
        assert!(bytes.len() > 30000);
        assert_eq!(&bytes[16..24], &[0, 0, 5, 0, 0, 0, 2, 208]);
    }

    #[tokio::test]
    #[ignore = "Requires macOS Chrome and Node; verifies actual process cleanup on cancel"]
    async fn cancelling_capture_kills_the_owned_browser_group() {
        let dir = tempfile::tempdir().unwrap();
        web_capture_fixture(dir.path());
        let op = dir.path().to_owned();
        let task = tokio::spawn(async move { capture(PLUGIN_ID, &op, &op, false, false).await });
        tokio::time::timeout(Duration::from_secs(25), async {
            while !dir
                .path()
                .join("capture-profile/DevToolsActivePort")
                .is_file()
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        let live = || {
            let output = cadre_process::command("ps")
                .args(["-axo", "command"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout).contains(&format!(
                "--user-data-dir={}",
                dir.path().join("capture-profile").display()
            ))
        };
        assert!(live(), "test must observe the browser before cancelling");
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(5), async {
            while live() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the cancelled capture leaked Chrome");
    }

    #[tokio::test]
    #[ignore = "Requires the official macOS Godot editor and installed Web templates"]
    async fn official_godot_exports_wasm_and_pck() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("snapshot");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("project.godot"), "config_version=5\n[application]\nconfig/name=\"Sync smoke\"\nrun/main_scene=\"res://main.tscn\"\n[gui]\ntheme/custom=\"res://theme.tres\"\n[rendering]\nrenderer/rendering_method=\"gl_compatibility\"\n").unwrap();
        std::fs::write(root.join("icon.svg"), r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#ffffff"/></svg>"##).unwrap();
        std::fs::write(root.join("theme.tres"), "[gd_resource type=\"Theme\" load_steps=2 format=3]\n[ext_resource type=\"Texture2D\" path=\"res://icon.svg\" id=\"1\"]\n[resource]\nButton/icons/icon=ExtResource(\"1\")\n").unwrap();
        std::fs::write(
            root.join("main.tscn"),
            "[gd_scene format=3]\n[node name=\"Game\" type=\"Node2D\"]\n",
        )
        .unwrap();
        std::fs::write(root.join("export_presets.cfg"), "[preset.0]\nname=\"Web\"\nplatform=\"Web\"\nexport_filter=\"all_resources\"\ninclude_filter=\"\"\nexclude_filter=\"\"\n[preset.0.options]\nvariant/thread_support=false\n").unwrap();
        // Keep the source-side .import metadata but drop generated caches, as
        // happens when Sync freezes a source-only snapshot into build-work.
        let imported = cadre_process::tokio_command("/Applications/Godot.app/Contents/MacOS/Godot")
            .args(["--headless", "--path", ".", "--import"])
            .current_dir(&root)
            .output()
            .await
            .unwrap();
        assert!(imported.status.success());
        assert!(root.join("icon.svg.import").is_file());
        std::fs::remove_dir_all(root.join(".godot")).unwrap();
        let mut state = State::new(&root, "https://zero-staging.alayalab.ai".into());
        state.build = Build {
            kind: "godot".into(),
            output_dir: "dist".into(),
        };
        let output = build(
            &root,
            dir.path(),
            &mut state,
            Some("/Applications/Godot.app/Contents/MacOS/Godot"),
        )
        .await
        .unwrap_or_else(|e| panic!("{e:?}\n{:?}", state.log));
        assert!(root.join(".gear-zero/import-first.stderr.log").is_file());
        let files = project::scan(&output, &state.build, true, &state.source_paths).unwrap();
        for extension in ["html", "wasm", "pck"] {
            assert!(
                files
                    .iter()
                    .any(|f| f.path.ends_with(&format!(".{extension}"))),
                "missing {extension}"
            );
        }
    }

    #[tokio::test]
    #[ignore = "Runs the locally installed npm package manager"]
    async fn npm_builds_a_locked_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("snapshot");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("package.json"),
            r#"{"name":"sync-smoke","version":"1.0.0","scripts":{"build":"node build.cjs"}}"#,
        )
        .unwrap();
        std::fs::write(root.join("package-lock.json"),r#"{"name":"sync-smoke","version":"1.0.0","lockfileVersion":3,"packages":{"":{"name":"sync-smoke","version":"1.0.0"}}}"#).unwrap();
        std::fs::write(root.join("build.cjs"),"const fs=require('fs');fs.mkdirSync('dist');fs.writeFileSync('dist/index.html','<h1>game</h1>');").unwrap();
        let mut state = State::new(&root, "https://zero-staging.alayalab.ai".into());
        state.build = Build {
            kind: "npm".into(),
            output_dir: "dist".into(),
        };
        let output = build(&root, dir.path(), &mut state, None)
            .await
            .unwrap_or_else(|e| panic!("{e:?}\n{:?}", state.log));
        assert_eq!(
            std::fs::read_to_string(output.join("index.html")).unwrap(),
            "<h1>game</h1>"
        );
    }
}
pub(super) fn replace_base(
    dir: &Path,
    source: &Path,
    build: &Build,
    source_paths: &std::collections::BTreeSet<String>,
    rules: &ignore::Rules,
) -> Result<String> {
    let name = format!("base-{}", uuid::Uuid::new_v4());
    let temp = dir.join(&name);
    project::copy_snapshot(
        source,
        &temp,
        &project::scan_scoped(source, build, false, source_paths, rules)?,
    )?;
    Ok(name)
}

pub(super) fn writeback_upload(
    _root: &Path,
    dir: &Path,
    op: &Path,
    state: &mut State,
    head: &str,
) -> Result<()> {
    if state
        .binding
        .as_ref()
        .is_some_and(|b| b["helpRequestId"].is_string())
    {
        state.help_import_id = state.server_job.clone().or(state.help_import_id.clone());
    }
    let merged = op.join("merged");
    let rules = state
        .scope
        .as_ref()
        .map(|s| s.rules.clone())
        .unwrap_or_default();
    // Upload is a snapshot operation: the server has already atomically
    // replaced its source tree, so local edits made during the build remain
    // local and are picked up by the next explicit upload.
    state.base_snapshot = Some(replace_base(
        dir,
        &merged,
        &state.build,
        &state.source_paths,
        &rules,
    )?);
    state.source_paths =
        project::scan_scoped(&merged, &state.build, false, &state.source_paths, &rules)?
            .into_iter()
            .map(|file| file.path)
            .collect();
    state.head = Some(head.into());
    state.cloud_head = Some(head.into());
    state.server_job = None;
    state.local_apply_status = Some("applied".into());
    state.recovery_required = false;
    state.cloud_merge = None;
    phase(dir, state, "ready", "源码已上传，本地版本完整覆盖云端。")
}

impl Router {
    pub(super) async fn workflow(
        &self,
        root: &Path,
        dir: &Path,
        state: &mut State,
        resume: bool,
    ) -> Result<()> {
        if state.action == "push" {
            return self.push_source(root, dir, state).await;
        }
        if state.action == "merge" {
            return self.prepare_cloud_merge(root, dir, state, resume).await;
        }
        let op = operation_dir(dir, state)?;
        std::fs::create_dir_all(&op).map_err(io)?;
        if op.join("apply.json").exists() {
            return Err(fail(
                "RECOVERY_REQUIRED",
                "上次写回中断，请先恢复本地文件。",
            ));
        }
        let empty_download = state.action == "download" && state.empty_directory_download;
        if empty_download {
            project::check_empty_download(root, &op)?;
        }
        if state.action == "upload"
            && (self.0.plugin_id == PLUGIN_ID || op.join("manifest.json").exists())
        {
            let manifest: Value = load(&op.join("manifest.json")).map_err(|_| {
                fail(
                    "LEGACY_SNAPSHOT_REQUIRED",
                    "请恢复原上传快照后继续；不会重新构建旧任务。",
                )
            })?;
            return self
                .transfer_manifest(root, dir, state, &op, manifest)
                .await;
        }
        if state.action == "upload" {
            ignore::require_upload(root)?;
            if (!resume || !op.join("prepared.json").exists())
                && root.join(project::CONFIG).exists()
            {
                let config = project::contained(root, project::CONFIG)?;
                let build = load::<Build>(&config)
                    .and_then(|build| {
                        project::check_build(&build)?;
                        Ok(build)
                    })
                    .map_err(|error| {
                        fail(
                            "BUILD_CONFIG",
                            &format!(
                                "本地 gear-zero.build.json 无效：{} 请修复后重新上传。",
                                error.message
                            ),
                        )
                    })?;
                if state.scope.is_some() && build != state.build {
                    return Err(fail(
                        "BUILD_CONFIG",
                        "构建配置在确认范围后变化，请取消本轮并重新检查。",
                    ));
                }
                state.build = build;
            }
        }
        let local = op.join("local");
        let cloud = op.join("cloud");
        let merged = op.join("merged");
        let server = state.server.clone();
        let legacy_prepared =
            resume && !state.ignore_supported && op.join("prepared.json").exists();
        if legacy_prepared && state.action == "upload" {
            return Err(fail(
                "IGNORE_UPGRADE",
                "旧任务未固定有效排除规则，请取消本轮任务、补齐规则后重新上传。",
            ));
        }
        if !legacy_prepared && !self.prepare_scope(root, dir, state).await? {
            phase(
                dir,
                state,
                "scope",
                "请先检查并确认源码同步范围；本地排除文件始终保留",
            )?;
            return Ok(());
        }
        // Frozen legacy snapshots retain their original, unfiltered contract.
        let rules = state
            .scope
            .as_ref()
            .map(|s| s.rules.clone())
            .unwrap_or_default();
        if state.action == "upload" {
            rules.require_upload()?;
        }
        let local_rules = state
            .scope
            .as_ref()
            .map(|s| s.local.clone())
            .unwrap_or_else(|| rules.clone());
        if state.action == "upload"
            && rules != ignore::Rules::read_for(root, &state.build, &state.source_paths)?
        {
            return Err(fail(
                "IGNORE_CHANGED",
                "确认的排除规则与本地不同，请先将规则保存到本地，再取消本轮并重新上传。",
            ));
        }
        if !resume || !op.join("prepared.json").exists() {
            state.download_progress = None;
            state.download_updated_at = None;
            // An interrupted download is not a complete merge input. Restart
            // preparation using only disposable operation-owned directories.
            for path in [&local, &cloud, &merged] {
                if path.exists() {
                    std::fs::remove_dir_all(path).map_err(io)?;
                }
            }
            phase(dir, state, "snapshot", "检查并复制本地源码")?;
            if state.action == "upload" {
                if !source_plan::prepare(root, dir, state, &rules)? {
                    return Ok(());
                }
                source_plan::snapshot(root, &local, dir, state, &rules)?;
            } else {
                project::copy_snapshot(
                    root,
                    &local,
                    &project::scan_scoped(root, &state.build, false, &state.source_paths, &rules)?,
                )?;
            }
            if ignore::Rules::read_fixed(root, &state.build, &state.source_paths, &local_rules)?
                != local_rules
            {
                return Err(fail(
                    "IGNORE_CHANGED",
                    "复制源码期间排除规则已变化，请取消并重新检查范围。",
                ));
            }
            // Preserve original rule inputs in the disposable local side even
            // when the agreed scope excludes one of their parent directories.
            local_rules.write(&local)?;
            if let Some(binding) = state.binding.as_ref() {
                let game = text(binding, "gameId")?.to_owned();
                let source_route = assistance::route(binding, &format!("/games/{game}/source"));
                phase(dir, state, "downloading", "检查并下载云端修改")?;
                let pinned = op.join("download-source.json");
                let pin_snapshot = state.scope.is_some() || state.action == "download";
                let snapshot = if pin_snapshot && pinned.exists() {
                    load(&pinned)?
                } else {
                    let value = if let Some(scope) = &state.scope {
                        let body = json!({"commitId":scope.head,"sourceIgnore":scope.manifest(),"rulePaths":scope.cloud.files.keys().collect::<Vec<_>>()});
                        self.source_api(dir, state, "POST", &source_route, Some(body))
                            .await?
                    } else {
                        self.source_api(dir, state, "GET", &source_route, None)
                            .await?
                    };
                    if state.action == "download" {
                        let head = value["head"].as_str().unwrap_or_default();
                        if !matches!(head.len(), 40 | 64)
                            || !head.bytes().all(|b| b.is_ascii_hexdigit())
                            || value["files"]
                                .as_array()
                                .is_none_or(|files| files.is_empty())
                        {
                            return Err(fail("SOURCE_EMPTY", "该游戏尚无可下载的源码。"));
                        }
                        super::download::validate_snapshot(&value)?;
                    }
                    if let Some(scope) = &state.scope {
                        if value["head"].as_str() != scope.head.as_deref()
                            || value["scopeVersion"] != 1
                        {
                            return Err(fail(
                                "SOURCE_CHANGED",
                                "云端快照与已确认范围不一致，请重新检查。",
                            ));
                        }
                        let mut excluded = ignore::Matcher::new(&rules)?;
                        for file in super::download::validate_snapshot(&value)? {
                            // Original cloud rules are merge inputs, even when
                            // their directory exits the agreed source scope.
                            if !scope.cloud.files.contains_key(&file.path)
                                && excluded.excludes(&file.path, false)?
                            {
                                return Err(fail(
                                    "SOURCE_SCOPE",
                                    "服务器返回了已排除文件，请更新服务后重试。",
                                ));
                            }
                        }
                    }
                    if pin_snapshot {
                        save(&pinned, &value)?;
                    }
                    value
                };
                state.cloud_head = snapshot["head"].as_str().map(str::to_owned);
                if state.action == "upload" && state.cloud_head != state.head {
                    return Err(fail(
                        "SOURCE_CHANGED",
                        "云端版本已变化。请先备份本地修改，再拉取或重新下载云端源码后交付；拉取会覆盖本地受管理文件。",
                    ));
                }
                state.source_paths.extend(
                    super::download::validate_snapshot(&snapshot)?
                        .into_iter()
                        .map(|file| file.path),
                );
                self.download_source(dir, state, &game, &snapshot, &cloud)
                    .await?;
                if let Some(scope) = &state.scope {
                    if ignore::Rules::read_fixed(
                        &cloud,
                        &state.build,
                        &state.source_paths,
                        &scope.cloud,
                    )? != scope.cloud
                    {
                        return Err(fail(
                            "SOURCE_SCOPE",
                            "云端规则文件与固定快照不一致，请重新检查。",
                        ));
                    }
                }
                let source = if state.action == "upload" {
                    phase(dir, state, "snapshot", "使用本地源码准备交付快照")?;
                    &local
                } else {
                    phase(dir, state, "applying", "使用云端源码覆盖本地受管理文件")?;
                    &cloud
                };
                project::copy_snapshot(
                    source,
                    &merged,
                    &project::scan_scoped(
                        source,
                        &state.build,
                        false,
                        &state.source_paths,
                        &rules,
                    )?,
                )?;
                if state.action == "upload" {
                    rules.write(&merged)?;
                }
                state.conflicts.clear();
                save(&dir.join("state.json"), state)?;
                save(&op.join("prepared.json"), &true)?;
            } else {
                if state.action == "pull" {
                    return Err(fail("UPLOAD_FIRST", "先上传项目，建立云端绑定。"));
                }
                project::copy_snapshot(
                    &local,
                    &merged,
                    &project::scan_scoped(
                        &local,
                        &state.build,
                        false,
                        &state.source_paths,
                        &rules,
                    )?,
                )?;
                rules.write(&merged)?;
                save(&op.join("prepared.json"), &true)?;
            }
        }
        if !state.conflicts.is_empty() {
            return Err(fail("CONFLICTS", "请先解决所有冲突。"));
        }
        if matches!(state.action.as_str(), "pull" | "download") {
            let build = if merged.join(project::CONFIG).exists() {
                let build = load(&merged.join(project::CONFIG))?;
                project::check_build(&build)?;
                build
            } else if state.action == "download" {
                State::new(&merged, server.clone()).build
            } else {
                state.build.clone()
            };
            if state.action == "pull" {
                state.build = build.clone();
            }
            phase(dir, state, "applying", "安全写回本地文件")?;
            let apply = if empty_download {
                project::apply_empty_download
            } else {
                project::overwrite_scoped
            };
            let changes = match apply(
                root,
                &merged,
                &op,
                &state.build,
                &state.source_paths,
                &rules,
            ) {
                Ok(changes) => changes,
                Err(error) => {
                    if state.action == "download"
                        && !empty_download
                        && !op.join("apply.json").exists()
                    {
                        // Re-snapshot new local edits on retry, retaining the pinned cloud snapshot.
                        std::fs::remove_file(op.join("prepared.json")).map_err(io)?;
                    }
                    return Err(error);
                }
            };
            state.base_snapshot = Some(replace_base(
                dir,
                &cloud,
                &state.build,
                &state.source_paths,
                &rules,
            )?);
            state.head = state.cloud_head.clone();
            state.build = build;
            // Each assistance download opens as its own Cadre project, even
            // when its chosen parent belongs to another Git repository.
            if state.action == "download"
                && state
                    .binding
                    .as_ref()
                    .is_some_and(|b| b["helpRequestId"].is_string())
                && !root.join(".git").exists()
            {
                let output = cadre_process::command("git")
                    .args(["init", "--initial-branch=main"])
                    .arg(root)
                    .output()
                    .map_err(io)?;
                if !output.status.success() {
                    return Err(fail("PROJECT_INIT", "无法初始化本地项目，请重试下载。"));
                }
            }
            state.local_sync_result = Some(LocalSyncResult {
                operation_id: state
                    .operation
                    .clone()
                    .ok_or_else(|| fail("TASK_MISSING", "缺少同步操作记录。"))?,
                action: state.action.clone(),
                path: root.to_owned(),
                head: state.head.clone(),
                completed_at: progress::now_ms(),
                changes,
            });
            phase(
                dir,
                state,
                "ready",
                if state.action == "download" {
                    "游戏源码已下载并关联。"
                } else {
                    "云端源码已覆盖本地"
                },
            )?;
            return Ok(());
        }
        ignore::require_upload(&merged).map_err(|error| {
            fail(
                &error.code,
                &format!("{} 请取消本轮任务、补齐规则后重新上传。", error.message),
            )
        })?;
        if ignore::Rules::read_for(&merged, &state.build, &state.source_paths)? != rules {
            return Err(fail(
                "IGNORE_CHANGED",
                "冻结源码的排除规则已变化，请取消本轮任务、补齐规则后重新上传。",
            ));
        }
        let manifest_path = op.join("manifest.json");
        let manifest: Value = if manifest_path.exists() {
            load(&manifest_path)?
        } else {
            // Build settings travel in the manifest. Keep the source snapshot
            // identical to the reviewed local files, including any config file.
            let playable = self
                .build_playable(dir, state, &op)
                .await
                .map_err(|mut error| {
                    error
                        .message
                        .push_str(" 本轮已固定源码；修复构建环境后可重试当前快照，修改项目文件后请取消本轮并重新上传。");
                    error
                })?;
            let source =
                project::scan_scoped(&merged, &state.build, false, &state.source_paths, &rules)?;
            let files:Vec<Value>=source.iter().map(|f|json!({"kind":"source","path":f.path,"sha256":f.sha256,"size":f.size,"mode":f.mode}))
                .chain(playable.iter().map(|f|json!({"kind":"playable","path":f.path,"sha256":f.sha256,"size":f.size}))).collect();
            let help_id = state
                .binding
                .as_ref()
                .and_then(|b| b["helpRequestId"].as_str());
            let mut value = json!({"mode":"playable","operationId":state.operation,"expectedHead":state.cloud_head.as_ref().or(state.head.as_ref()),"build":state.build,
                "presentation":if help_id.is_some() { None } else { state.presentation.as_ref().map(presentation::Presentation::cloud_value) },"files":files});
            if let Some(id) = help_id {
                value["helpRequestId"] = json!(id);
            }
            if let Some(scope) = &state.scope {
                value["sourceIgnore"] = scope.manifest();
            }
            save(&op.join("screenshot-required.json"), &true)?;
            save(&manifest_path, &value)?;
            value
        };
        self.transfer_manifest(root, dir, state, &op, manifest)
            .await
    }

    pub(super) async fn check_upload_language(
        &self,
        dir: &Path,
        state: &mut State,
        op: &Path,
    ) -> Result<()> {
        phase(dir, state, "language-check", "正在检查英文入口与游戏启动")?;
        let mut check = LanguageCheck {
            operation_id: state.operation.clone().unwrap_or_default(),
            read: false,
            error: None,
            entry: None,
            ready: false,
            extra_entry_exists: false,
            rendition: false,
        };
        if let Some(content) = &state.content {
            save(&op.join("language-input.json"), content)?;
        }
        let result = async {
            #[cfg(test)]
            if self.0.fail_language_probe {
                return Err(fail("SCREENSHOT_CHROME", "test probe unavailable"));
            }
            if !cfg!(any(target_os = "macos", target_os = "linux", windows)) {
                return Err(fail(
                    "LANGUAGE_PLATFORM",
                    "当前平台暂不支持 lang 参数自动检查。",
                ));
            }
            capture(
                self.0.plugin_id,
                &self.0.state_dir,
                op,
                state.build.kind == "godot",
                true,
            )
            .await
        }
        .await;
        match result {
            Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                Ok(report) if report["read"].is_boolean() => {
                    check.read = report["read"] == true;
                    check.entry = report["entry"].as_str().map(str::to_owned);
                    check.ready = report["ready"] == true;
                    check.extra_entry_exists = report["extraEntryExists"] == true;
                    check.rendition = report["rendition"] == true;
                    check.error = report["error"].as_str().map(str::to_owned);
                }
                _ => check.error = Some("检查工具未返回有效结果。".into()),
            },
            Err(error) => {
                check.error = Some(match error.code.as_str() {
                    "SCREENSHOT_NODE" => "缺少 Node.js，未运行 lang 参数检查。".into(),
                    "SCREENSHOT_CHROME" => "Chrome 无法启动，未运行 lang 参数检查。".into(),
                    "SCREENSHOT_TIMEOUT" => "lang 参数检查超时。".into(),
                    "SCREENSHOT_FAILED" => format!(
                        "lang 参数检查进程失败，详情见 {}。",
                        op.join("capture.log").display()
                    ),
                    _ => error.message,
                })
            }
        }
        state.log.push(
            if state.content.is_some() {
                if check.error.is_some() {
                    "英文入口：加载未通过。"
                } else if check.ready {
                    "英文入口：加载通过；请在试玩中确认翻译内容。"
                } else {
                    "英文入口：未声明。"
                }
            } else if check.error.is_some() {
                "lang 参数：无法判断。"
            } else if check.read {
                "lang 参数：启动入口已读取；不验证翻译内容。"
            } else {
                "lang 参数：未检测到读取，可能使用其他解析方式。"
            }
            .into(),
        );
        if let Some(error) = &check.error {
            state.log.push(error.clone());
        }
        let error = state.content.as_ref().and(check.error.clone());
        state.language_check = Some(check);
        save(&dir.join("state.json"), state)?;
        if let Some(error) = error {
            return Err(fail(
                "ENGLISH_ENTRY",
                &format!("英文入口检查未通过：{error}；尚未上传。"),
            ));
        }
        Ok(())
    }

    pub(super) async fn build_playable(
        &self,
        dir: &Path,
        state: &mut State,
        op: &Path,
    ) -> Result<Vec<project::File>> {
        let frozen = op.join("frozen-playable.json");
        if frozen.exists() {
            let files: Vec<project::File> = load(&frozen)?;
            for file in &files {
                let bytes = std::fs::read(project::contained(&op.join("playable"), &file.path)?)
                    .map_err(io)?;
                if project::digest(&bytes) != file.sha256 || bytes.len() as u64 != file.size {
                    return Err(fail(
                        "SNAPSHOT_CHANGED",
                        "冻结试玩文件已变化，请取消后重新上传。",
                    ));
                }
            }
            return Ok(files);
        }
        let merged = op.join("merged");
        let rules = state
            .scope
            .as_ref()
            .map(|s| s.rules.clone())
            .unwrap_or_default();
        let config = crate::paths::read_plugin_config(&self.0.state_dir, self.0.plugin_id);
        let built = op.join("build-work");
        if built.exists() {
            std::fs::remove_dir_all(&built).map_err(io)?;
        }
        project::copy_snapshot(
            &merged,
            &built,
            &project::scan_scoped(&merged, &state.build, false, &state.source_paths, &rules)?,
        )?;
        // Old cloud-tracked output can be part of the source snapshot too.
        // A successful command must produce a fresh Web entry, not reuse it.
        if state.build.kind != "static"
            && state.build.output_dir != "."
            && built.join(&state.build.output_dir).exists()
        {
            let output = project::contained(&built, &state.build.output_dir)?;
            std::fs::remove_dir_all(output).map_err(io)?;
        }
        let output = build(
            &built,
            dir,
            state,
            config.get("godotPath").and_then(Value::as_str),
        )
        .await?;
        // A source-controlled promo image must not compete with the fresh
        // reference at the same version asset path. Capture the final tree.
        let playable: Vec<_> = project::scan(&output, &state.build, true, &state.source_paths)?
            .into_iter()
            .filter(|f| !f.path.eq_ignore_ascii_case("promo/screenshot.png"))
            .collect();
        let destination = op.join("playable");
        if destination.exists() {
            std::fs::remove_dir_all(&destination).map_err(io)?;
        }
        project::copy_snapshot(&output, &destination, &playable)?;
        if !playable
            .iter()
            .any(|f| f.path == "index.html" && f.size > 0)
        {
            return Err(fail(
                "PLAYABLE_MISSING",
                "Web 构建缺少有效的 index.html，尚未上传。",
            ));
        }
        save(&frozen, &playable)?;
        Ok(playable)
    }

    pub(super) async fn transfer_manifest(
        &self,
        root: &Path,
        dir: &Path,
        state: &mut State,
        op: &Path,
        manifest: Value,
    ) -> Result<()> {
        let manifest = self
            .ensure_screenshot(dir, state, op, manifest, false)
            .await?;
        let server = state.server.clone();
        let merged = op.join("merged");
        if state.binding.is_none() || state.server_job.is_none() {
            require_playable_upload(state, &manifest, op)?;
            screenshot::validate_receipt(state, op, &manifest)?;
            ignore::validate_upload(
                &merged,
                &state.build,
                &state.source_paths,
                &manifest,
                state.scope.as_ref(),
            )?;
        }
        if state.binding.is_none() {
            phase(dir, state, "binding", "创建私有 Gear Zero 游戏")?;
            state.binding=Some(self.api(&server,"POST","/projects",Some(json!({"localProjectId":state.project_id,"title":state.title,"build":state.build,"presentation":manifest["presentation"]})),true).await?);
            save(&dir.join("state.json"), state)?;
        }
        if state.server_job.is_none() {
            // Imports already replace the source tree. Older frozen manifests
            // contain this unsupported flag; omit it without changing the snapshot.
            let mut request = manifest.clone();
            if let Some(fields) = request.as_object_mut() {
                fields.remove("replaceSource");
            }
            save(&op.join("registered.json"), &request)?;
            self.reconcile_registration(dir, state, &request, true)
                .await?;
        }
        let job = state.server_job.as_ref().unwrap().clone();
        let files_done = state
            .upload_progress
            .as_ref()
            .is_some_and(|p| p.total_files > 0 && p.completed_files == p.total_files);
        let current = if files_done {
            json!({"status":"finalizing"})
        } else {
            self.api(&server, "GET", &format!("/imports/{job}"), None, true)
                .await?
        };
        if current["status"] == "uploading" {
            require_playable_upload(state, &manifest, op)?;
            screenshot::validate_receipt(state, op, &manifest)?;
            ignore::validate_upload(
                &merged,
                &state.build,
                &state.source_paths,
                &manifest,
                state.scope.as_ref(),
            )?;
            let files = manifest["files"]
                .as_array()
                .ok_or_else(|| fail("MANIFEST", "上传清单损坏。"))?;
            state.upload_progress = Some(progress::FileProgress {
                total_files: files.len() as u64,
                total_bytes: files.iter().map(|f| f["size"].as_u64().unwrap_or(0)).sum(),
                ..Default::default()
            });
            phase(dir, state, "uploading", "上传源码与试玩产物")?;
            // Servers that split bundles skip both the files they already own
            // and the per-file round trips; older ones keep the loop below.
            let bundled = current["bundle"]["version"] == 1;
            if bundled {
                self.upload_bundled(dir, state, op, &manifest, &current)
                    .await?;
            }
            for (index, file) in manifest["files"]
                .as_array()
                .ok_or_else(|| fail("MANIFEST", "上传清单损坏。"))?
                .iter()
                .enumerate()
                .filter(|_| !bundled)
            {
                let path = text(file, "path")?;
                let data = std::fs::read(bundle::snapshot_file(op, file)?).map_err(io)?;
                if project::digest(&data) != text(file, "sha256")? {
                    return Err(fail("SNAPSHOT_CHANGED", "上传快照已变化。"));
                }
                let destination = self
                    .api(
                        &server,
                        "POST",
                        &format!("/imports/{job}/files/{index}/url"),
                        Some(json!({})),
                        true,
                    )
                    .await?;
                let mut gzip = destination["chunkEncodings"]
                    .as_array()
                    .is_some_and(|encodings| encodings.iter().any(|encoding| encoding == "gzip"));
                let small_signed = destination["mode"] == "signed" && data.len() <= CHUNK_BYTES;
                let first_received = current["uploaded"][index.to_string()]["0"].is_object();
                let mut first_compressed =
                    if small_signed && !first_received && data.len() > 64 * 1024 {
                        gzip_chunk(&data, gzip).await?
                    } else {
                        None
                    };
                // Keep direct storage PUTs for small savings: chunk receipts add
                // a database write and an API/storage hop for each file.
                if small_signed
                    && !first_received
                    && first_compressed
                        .as_ref()
                        .is_none_or(|c| data.len() - c.len() < 64 * 1024)
                {
                    let url = text(&destination, "url")?;
                    if !url.starts_with("https://storage.googleapis.com/") {
                        return Err(fail("UPLOAD_URL", "上传地址不是受支持的对象存储。"));
                    }
                    // The object-storage request receives the signed URL only,
                    // never the account's desktop token.
                    let response = self
                        .0
                        .http
                        .send(HttpRequest {
                            method: "PUT",
                            url: url.into(),
                            headers: vec![(
                                "content-type".into(),
                                "application/octet-stream".into(),
                            )],
                            body: Some(data),
                        })
                        .await
                        .map_err(|_| fail("NETWORK", "对象存储上传中断，请重试。"))?;
                    if !response.ok() {
                        return Err(fail(
                            "UPLOAD_FAILED",
                            "对象存储拒绝上传，请重试获取新地址。",
                        ));
                    }
                    if let Some(progress) = state.upload_progress.as_mut() {
                        progress.completed_files += 1;
                        state.upload_updated_at = Some(progress::now_ms());
                        progress.completed_bytes += file["size"].as_u64().unwrap_or(0);
                    }
                    phase(
                        dir,
                        state,
                        "uploading",
                        &format!(
                            "已上传 {}/{}：{path}",
                            index + 1,
                            manifest["files"].as_array().unwrap().len()
                        ),
                    )?;
                    continue;
                }
                // Chunk receipts are durable and overwrite only this operation's
                // same indexed chunk. Lost HTTP replies are safe to retry.
                for (chunk, offset) in (0..data.len().max(1)).step_by(CHUNK_BYTES).enumerate() {
                    if current["uploaded"][index.to_string()][chunk.to_string()].is_object() {
                        continue;
                    }
                    let raw = &data[offset..(offset + CHUNK_BYTES).min(data.len())];
                    let compressed = if chunk == 0 && small_signed {
                        first_compressed.take()
                    } else {
                        gzip_chunk(raw, gzip).await?
                    };
                    let encoded = compressed.is_some();
                    let result = self
                        .client()
                        .upload_chunk(
                            &server,
                            &format!("/imports/{job}/files/{index}/chunks/{chunk}"),
                            compressed.unwrap_or_else(|| raw.to_vec()),
                            encoded,
                        )
                        .await;
                    if encoded
                        && result.as_ref().is_err_and(|error| {
                            matches!(
                                error.code.as_str(),
                                "invalid_chunk" | "unsupported_encoding"
                            )
                        })
                    {
                        // The destination response and PUT may reach different server revisions.
                        gzip = false;
                        self.client()
                            .upload_chunk(
                                &server,
                                &format!("/imports/{job}/files/{index}/chunks/{chunk}"),
                                raw.to_vec(),
                                false,
                            )
                            .await?;
                    } else {
                        result?;
                    }
                }
                if let Some(progress) = state.upload_progress.as_mut() {
                    progress.completed_files += 1;
                    state.upload_updated_at = Some(progress::now_ms());
                    progress.completed_bytes += file["size"].as_u64().unwrap_or(0);
                }
                phase(
                    dir,
                    state,
                    "uploading",
                    &format!(
                        "已上传 {}/{}：{path}",
                        index + 1,
                        manifest["files"].as_array().unwrap().len()
                    ),
                )?;
            }
        }
        phase(dir, state, "finalizing", "云端校验并登记私有版本")?;
        let result = self.finish_import(dir, state).await?;
        if let Some(binding) = state.binding.as_mut() {
            if result["versionId"].is_string() {
                binding["versionId"] = result["versionId"].clone();
            }
            binding["head"] = result["head"].clone();
        }
        if state.action == "push" {
            return self.finish_push(dir, state);
        }
        phase(dir, state, "applying", "上传成功，保存本地共同版本")?;
        writeback_upload(root, dir, op, state, text(&result, "head")?)
    }
}

fn contained_godot_path(root: &Path, relative: &str) -> crate::asset_studio::StudioResult<PathBuf> {
    let rel = Path::new(relative);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(fail("INVALID_PATH", "Path must stay inside the workspace."));
    }
    let root_canon = root.canonicalize().map_err(io)?;
    let full = root.join(rel).canonicalize().map_err(io)?;
    if !full.starts_with(&root_canon) {
        return Err(fail("INVALID_PATH", "Path escapes the workspace."));
    }
    Ok(full)
}

async fn resolve_godot_engine(
    configured: Option<&str>,
) -> crate::asset_studio::StudioResult<(PathBuf, String)> {
    let paths = match configured.filter(|p| !p.trim().is_empty()) {
        Some(path) => vec![PathBuf::from(path)],
        None => crate::godot_discovery::system_search_paths(),
    };
    for mut path in paths {
        if path.extension().is_some_and(|ext| ext == "app") {
            path = path.join("Contents/MacOS/Godot");
        }
        if !path.is_file() {
            continue;
        }
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        let mut cmd = cadre_process::tokio_command(&path);
        cmd.args(["--headless", "--version"]).kill_on_drop(true);
        if let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(5), cmd.output()).await {
            let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let major = version
                .split('.')
                .next()
                .and_then(|s| s.parse::<u32>().ok());
            if output.status.success() && major == Some(4) {
                return Ok((path, version));
            }
        }
    }
    Err(fail(
        "GODOT_NOT_FOUND",
        "Install Godot 4 or set its path in plugin settings.",
    ))
}
