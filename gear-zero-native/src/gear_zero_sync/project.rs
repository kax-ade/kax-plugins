//! Snapshot and merge files without touching the user's Git index or history.
use super::{fail, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub const CONFIG: &str = "gear-zero.build.json";
pub const MAX_FILE: u64 = 256 * 1024 * 1024;
pub const MAX_TOTAL: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    #[serde(default = "default_mode")]
    pub mode: String,
}
fn default_mode() -> String {
    "100644".into()
}
pub fn set_mode(path: &Path, mode: &str) -> Result<()> {
    if !matches!(mode, "100644" | "100755") {
        return Err(fail("FILE_MODE", "不支持的文件权限。"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            path,
            std::fs::Permissions::from_mode(if mode == "100755" { 0o755 } else { 0o644 }),
        )
        .map_err(io)?;
    }
    // Windows has no executable bit; the mode is validated above and carried in the manifest.
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Build {
    pub kind: String,
    pub output_dir: String,
}

pub fn digest(bytes: &[u8]) -> String {
    crate::node_runtime::sha256_hex(bytes)
}
pub fn io(e: std::io::Error) -> super::Error {
    fail("PROJECT_IO", &e.to_string())
}
pub fn safe(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > 512
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
        || path.split('/').any(|p| {
            matches!(
                p.to_lowercase().as_str(),
                "" | "."
                    | ".."
                    | ".git"
                    | ".godot"
                    | ".cadre"
                    | ".gear-zero"
                    | "node_modules"
                    | ".ssh"
                    | ".aws"
                    | ".gnupg"
            )
        })
    {
        return Err(fail(
            "INVALID_PATH",
            &format!(
                "路径不受支持：{path}。必须位于项目内，且不能包含缓存、凭据目录或特殊控制字符。"
            ),
        ));
    }
    if secret(path) {
        return Err(fail("SENSITIVE_FILE", "凭据文件和 submodule 不能同步。"));
    }
    Ok(())
}
fn secret(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    name == ".env"
        || (name.starts_with(".env.") && !matches!(name.as_str(), ".env.example" | ".env.sample"))
        || matches!(
            name.as_str(),
            ".npmrc" | ".pypirc" | ".netrc" | "id_rsa" | "id_ed25519" | ".gitmodules"
        )
        || [".pem", ".p12", ".pfx", ".key"]
            .iter()
            .any(|s| name.ends_with(s))
}
pub fn check_build(build: &Build) -> Result<()> {
    if !matches!(build.kind.as_str(), "godot" | "static" | "npm" | "pnpm") {
        return Err(fail("BUILD_KIND", "选择 Godot、静态 HTML、npm 或 pnpm。"));
    }
    if build.output_dir != "." {
        safe(&build.output_dir)?;
    }
    Ok(())
}
pub fn contained(root: &Path, relative: &str) -> Result<PathBuf> {
    if relative != "." {
        safe(relative)?;
    }
    let root = root.canonicalize().map_err(io)?;
    let mut cursor = root.clone();
    for part in relative.split('/').filter(|p| *p != ".") {
        cursor.push(part);
        if std::fs::symlink_metadata(&cursor)
            .map_err(io)?
            .file_type()
            .is_symlink()
        {
            return Err(fail("SYMLINK", "不支持符号链接，请选择实际项目目录。"));
        }
    }
    let path = cursor.canonicalize().map_err(io)?;
    if !path.starts_with(root) {
        return Err(fail("INVALID_PATH", "项目路径越界。"));
    }
    Ok(path)
}

pub fn directories(workspace: &Path, relative: &str) -> Result<Vec<String>> {
    let root = contained(workspace, relative)?;
    let mut names = Vec::new();
    for entry in std::fs::read_dir(root).map_err(io)? {
        let entry = entry.map_err(io)?;
        // file_type does not follow symlinks; only offer directories inspect can use.
        if !entry.file_type().map_err(io)?.is_dir() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = if relative == "." {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        if safe(&path).is_ok() {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn generated(path: &str, build: &Build) -> bool {
    path.split('/').any(|part| {
        matches!(
            part.to_lowercase().as_str(),
            ".git"
                | ".godot"
                | ".cadre"
                | ".gear-zero"
                | "node_modules"
                | "target"
                | ".cache"
                | ".ds_store"
                | ".ssh"
                | ".aws"
                | ".gnupg"
        )
    }) || build.kind != "static"
        && build.output_dir != "."
        && (path == build.output_dir || path.starts_with(&format!("{}/", build.output_dir)))
}

pub fn selected_source(path: &str, build: &Build, tracked: &BTreeSet<String>) -> bool {
    !generated(path, build)
        || tracked.contains(path)
        || tracked
            .range(format!("{path}/")..)
            .next()
            .is_some_and(|p| p.starts_with(&format!("{path}/")))
}

pub fn scan(
    root: &Path,
    build: &Build,
    playable: bool,
    source_paths: &BTreeSet<String>,
) -> Result<Vec<File>> {
    let rules = if playable {
        super::ignore::Rules::default()
    } else {
        super::ignore::Rules::read_for(root, build, source_paths)?
    };
    scan_scoped(root, build, playable, source_paths, &rules)
}

pub fn scan_scoped(
    root: &Path,
    build: &Build,
    playable: bool,
    source_paths: &BTreeSet<String>,
    rules: &super::ignore::Rules,
) -> Result<Vec<File>> {
    scan_scoped_inner(root, build, playable, source_paths, rules, false)
}

/// Reviewed merges must refuse over-limit source instead of silently omitting new files.
pub fn scan_scoped_strict(
    root: &Path,
    build: &Build,
    playable: bool,
    source_paths: &BTreeSet<String>,
    rules: &super::ignore::Rules,
) -> Result<Vec<File>> {
    scan_scoped_inner(root, build, playable, source_paths, rules, true)
}

fn scan_scoped_inner(
    root: &Path,
    build: &Build,
    playable: bool,
    source_paths: &BTreeSet<String>,
    rules: &super::ignore::Rules,
    _strict: bool,
) -> Result<Vec<File>> {
    check_build(build)?;
    let mut ignored = if playable {
        None
    } else {
        Some(super::ignore::Matcher::new(rules)?)
    };
    let mut out = Vec::new();
    let mut queue = vec![root.to_owned()];
    let mut seen = BTreeSet::new();
    let mut total = 0;
    while let Some(dir) = queue.pop() {
        for entry in std::fs::read_dir(&dir).map_err(io)? {
            let entry = entry.map_err(io)?;
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .ok_or_else(|| fail("PATH_ENCODING", "文件名必须是 UTF-8。"))?
                .replace('\\', "/");
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let kind = entry.file_type().map_err(io)?;
            // Explicit project rules take precedence over historic cloud paths.
            // Prune before stat/read/count, including large excluded directories.
            if let Some(matcher) = &mut ignored {
                if matcher.excludes(&rel, kind.is_dir())? {
                    continue;
                }
            }
            let excluded = !selected_source(&rel, build, source_paths)
                || secret(&rel) && name != ".gitmodules";
            // Keep cloud-tracked source even under ordinary cache/output names,
            // but never adopt untracked generated siblings in those directories.
            if !playable
                && excluded
                && !source_paths.contains(&rel)
                && !rules.files.contains_key(&rel)
                && !rules
                    .files
                    .keys()
                    .any(|p| p.starts_with(&format!("{rel}/")))
                && !source_paths
                    .range(format!("{rel}/")..)
                    .next()
                    .is_some_and(|p| p.starts_with(&format!("{rel}/")))
            {
                continue;
            }
            safe(&rel)?;
            if kind.is_symlink() {
                return Err(fail("SYMLINK", &format!("不能同步符号链接：{rel}")));
            }
            if kind.is_dir() {
                if rel.split('/').count() > 32 {
                    return Err(fail("PROJECT_TOO_DEEP", "项目目录过深。"));
                }
                queue.push(path);
                continue;
            }
            if !kind.is_file() {
                return Err(fail("SPECIAL_FILE", "只支持普通文件。"));
            }
            let size = entry.metadata().map_err(io)?.len();
            if size > MAX_FILE {
                return Err(fail(
                    "PROJECT_FILE_TOO_LARGE",
                    &format!(
                        "单文件超限：{rel} 为 {:.2} MiB，上限 256 MiB。",
                        size as f64 / 1048576.0
                    ),
                ));
            }
            if total > MAX_TOTAL - size {
                return Err(fail("PROJECT_TOTAL_TOO_LARGE", &format!("总大小超限：扫描至 {rel} 时累计超过 512 MiB。请在 .gitignore 中排除验收产物。")));
            }
            total += size;
            let limit = if playable { 2000 } else { 20000 };
            if out.len() >= limit {
                return Err(fail(
                    "PROJECT_FILES_TOO_MANY",
                    &format!(
                        "文件数量超限：扫描至 {rel} 时至少 {} 个，上限 {limit} 个。",
                        out.len() + 1
                    ),
                ));
            }
            if !seen.insert(rel.to_lowercase()) {
                return Err(fail("CASE_COLLISION", "文件名仅大小写不同，无法安全同步。"));
            }
            let bytes = std::fs::read(&path).map_err(io)?;
            if bytes.starts_with(b"version https://git-lfs.github.com/spec/v1\n") {
                return Err(fail("LFS_UNSUPPORTED", "首版不支持 Git LFS。"));
            }
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                if entry.metadata().map_err(io)?.permissions().mode() & 0o111 != 0 {
                    "100755".into()
                } else {
                    default_mode()
                }
            };
            #[cfg(not(unix))]
            let mode = default_mode();
            out.push(File {
                path: rel,
                sha256: digest(&bytes),
                size: bytes.len() as u64,
                mode,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Metadata inventory before any source-limit decision or file read. Strict merge scans stay separate.
pub fn inventory_scoped(
    root: &Path,
    build: &Build,
    source_paths: &BTreeSet<String>,
    rules: &super::ignore::Rules,
) -> Result<Vec<super::source_plan::Measured>> {
    check_build(build)?;
    let folded_paths = source_paths.iter().map(|p| p.to_lowercase()).collect();
    let folded_build = Build {
        kind: build.kind.clone(),
        output_dir: build.output_dir.to_lowercase(),
    };
    let mut ignored = Some(super::ignore::Matcher::new(rules)?);
    let mut out = Vec::new();
    let mut queue = vec![root.to_owned()];
    let mut seen = BTreeSet::new();
    let mut entries = 0usize;
    let mut report_bytes = 0usize;
    while let Some(dir) = queue.pop() {
        for entry in std::fs::read_dir(&dir).map_err(io)? {
            let entry = entry.map_err(io)?;
            entries += 1;
            if entries > 100_000 {
                return Err(fail(
                    "SOURCE_PLAN_LIMIT",
                    "Source inventory exceeds 100000 entries; narrow the explicit source scope.",
                ));
            }
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .ok_or_else(|| fail("PATH_ENCODING", "文件名必须是 UTF-8。"))?
                .replace('\\', "/");
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let kind = entry.file_type().map_err(io)?;
            // Explicit project rules take precedence over historic cloud paths.
            // Prune before stat/read/count, including large excluded directories.
            if let Some(matcher) = &mut ignored {
                if matcher.excludes(&rel, kind.is_dir())? {
                    continue;
                }
            }
            let excluded = !selected_source(&rel.to_lowercase(), &folded_build, &folded_paths)
                || secret(&rel) && name != ".gitmodules";
            // Keep cloud-tracked source even under ordinary cache/output names,
            // but never adopt untracked generated siblings in those directories.
            if excluded
                && !source_paths.contains(&rel)
                && !rules.files.contains_key(&rel)
                && !rules
                    .files
                    .keys()
                    .any(|p| p.starts_with(&format!("{rel}/")))
                && !source_paths
                    .range(format!("{rel}/")..)
                    .next()
                    .is_some_and(|p| p.starts_with(&format!("{rel}/")))
            {
                continue;
            }
            safe(&rel)?;
            if kind.is_symlink() {
                return Err(fail("SYMLINK", &format!("不能同步符号链接：{rel}")));
            }
            if kind.is_dir() {
                if rel.split('/').count() > 32 {
                    return Err(fail("PROJECT_TOO_DEEP", "项目目录过深。"));
                }
                queue.push(path);
                continue;
            }
            if !kind.is_file() {
                return Err(fail("SPECIAL_FILE", "只支持普通文件。"));
            }
            let size = entry.metadata().map_err(io)?.len();
            if !seen.insert(rel.to_lowercase()) {
                return Err(fail("CASE_COLLISION", "文件名仅大小写不同，无法安全同步。"));
            }
            report_bytes = report_bytes.saturating_add(rel.len());
            if report_bytes > 4 * 1024 * 1024 {
                return Err(fail(
                    "SOURCE_PLAN_LIMIT",
                    "Source inventory names exceed 4 MiB; narrow the explicit source scope.",
                ));
            }
            out.push(super::source_plan::Measured {
                path: rel,
                bytes: size,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

pub fn copy_snapshot(root: &Path, destination: &Path, files: &[File]) -> Result<()> {
    std::fs::create_dir_all(destination).map_err(io)?;
    for file in files {
        let from = contained(root, &file.path)?;
        let data = std::fs::read(from).map_err(io)?;
        if digest(&data) != file.sha256 {
            return Err(fail("LOCAL_CHANGED", "打包时文件发生变化，请重试。"));
        }
        let to = destination.join(&file.path);
        std::fs::create_dir_all(to.parent().unwrap()).map_err(io)?;
        std::fs::write(&to, data).map_err(io)?;
        set_mode(&to, &file.mode)?;
    }
    Ok(())
}

// Test-only since 684294f0 moved source sync from a three-way merge to an explicit overwrite
// (`overwrite_scoped`); `ignore_tests.rs` still exercises the merge path.
#[cfg(test)]
fn git(root: &Path, args: &[&str]) -> Result<std::process::Output> {
    let mut cmd = cadre_process::command("git");
    for (k, _) in std::env::vars().filter(|(k, _)| k.starts_with("GIT_")) {
        cmd.env_remove(k);
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Gear Zero Sync")
        .env("GIT_AUTHOR_EMAIL", "sync@gear-zero.invalid")
        .env("GIT_COMMITTER_NAME", "Gear Zero Sync")
        .env("GIT_COMMITTER_EMAIL", "sync@gear-zero.invalid")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "-C",
        ])
        .arg(root)
        .args(args);
    cmd.output().map_err(io)
}
#[cfg(test)]
fn run(root: &Path, args: &[&str]) -> Result<String> {
    let out = git(root, args)?;
    if !out.status.success() {
        return Err(fail("GIT_FAILED", &String::from_utf8_lossy(&out.stderr)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}
#[cfg(test)]
fn replace_tree(root: &Path, source: &Path, files: &[File]) -> Result<()> {
    for entry in std::fs::read_dir(root).map_err(io)? {
        let entry = entry.map_err(io)?;
        if entry.file_name() == ".git" {
            continue;
        }
        if entry.file_type().map_err(io)?.is_dir() {
            std::fs::remove_dir_all(entry.path()).map_err(io)?;
        } else {
            std::fs::remove_file(entry.path()).map_err(io)?;
        }
    }
    copy_snapshot(source, root, files)?;
    run(root, &["add", "--all", "--force", "."])?;
    run(
        root,
        &["commit", "--quiet", "--allow-empty", "-m", "snapshot"],
    )?;
    Ok(())
}

/// All three trees are explicit snapshots; this repository is never the user's.
#[cfg(test)]
pub fn merge(
    base: &Path,
    local: &Path,
    cloud: &Path,
    result: &Path,
    build: &Build,
    source_paths: &BTreeSet<String>,
) -> Result<Vec<String>> {
    merge_scoped(
        base,
        local,
        cloud,
        result,
        build,
        source_paths,
        &super::ignore::Rules::read(local)?,
    )
}

#[cfg(test)]
pub fn merge_scoped(
    base: &Path,
    local: &Path,
    cloud: &Path,
    result: &Path,
    build: &Build,
    source_paths: &BTreeSet<String>,
    rules: &super::ignore::Rules,
) -> Result<Vec<String>> {
    let files = |root: &Path| -> Result<Vec<File>> {
        Ok(scan_scoped(root, build, false, source_paths, rules)?
            .into_iter()
            .filter(|f| !super::ignore::is_rule_file(&f.path))
            .collect())
    };
    std::fs::create_dir_all(result).map_err(io)?;
    run(result, &["init", "--quiet"])?;
    replace_tree(result, base, &files(base)?)?;
    run(result, &["branch", "cloud"])?;
    run(result, &["branch", "-M", "local"])?;
    replace_tree(result, local, &files(local)?)?;
    run(result, &["checkout", "--quiet", "cloud"])?;
    replace_tree(result, cloud, &files(cloud)?)?;
    run(result, &["checkout", "--quiet", "local"])?;
    let out = git(
        result,
        &["merge", "--no-commit", "--no-ff", "--no-stat", "cloud"],
    )?;
    let unmerged = git(result, &["diff", "--name-only", "--diff-filter=U", "-z"])?;
    let conflicts: Vec<_> = unmerged
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    if !out.status.success() && conflicts.is_empty() {
        return Err(fail("MERGE_FAILED", "源码合并失败，原项目未更改。"));
    }
    let mut paths = BTreeSet::new();
    let mut moved: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let candidates = files(local)?
        .into_iter()
        .chain(files(cloud)?)
        .collect::<Vec<_>>();
    for path in conflicts {
        if local.join(&path).exists() || cloud.join(&path).exists() {
            paths.insert(path);
            continue;
        }
        // Git preserves a file/directory conflict as `path~cloud` or
        // `path~local`. Present the real path and retain the displaced names
        // until an explicit whole-file/directory choice is made.
        let original = candidates
            .iter()
            .filter(|f| {
                path.starts_with(&format!("{}~", f.path))
                    && (local.join(&f.path).is_dir() || cloud.join(&f.path).is_dir())
            })
            .max_by_key(|f| f.path.len());
        let Some(original) = original else {
            return Err(fail(
                "STRUCTURAL_CONFLICT",
                "Git 返回无法安全映射的路径冲突；请重命名冲突文件后重试。原项目未更改。",
            ));
        };
        paths.insert(original.path.clone());
        moved.entry(original.path.clone()).or_default().push(path);
    }
    super::save(&result.join(".gear-zero/conflicts.json"), &moved)?;
    rules.write(result)?;
    Ok(paths.into_iter().collect())
}

pub fn clear_conflict_artifacts(merged: &Path, path: &str) -> Result<()> {
    let file = merged.join(".gear-zero/conflicts.json");
    if file.exists() {
        let moved: BTreeMap<String, Vec<String>> = super::load(&file)?;
        for (_, paths) in moved
            .iter()
            .filter(|(key, _)| *key == path || key.starts_with(&format!("{path}/")))
        {
            for path in paths {
                safe(path)?;
                if merged.join(path).is_file() {
                    std::fs::remove_file(merged.join(path)).map_err(io)?;
                }
            }
        }
    }
    Ok(())
}
pub fn remove_merged_path(merged: &Path, path: &str) -> Result<()> {
    safe(path)?;
    let target = merged.join(path);
    if target.is_dir() {
        std::fs::remove_dir_all(target).map_err(io)?;
    } else if target.exists() {
        std::fs::remove_file(target).map_err(io)?;
    }
    Ok(())
}
#[cfg(test)]
pub fn choose_tree(
    merged: &Path,
    source: &Path,
    path: &str,
    build: &Build,
    source_paths: &BTreeSet<String>,
) -> Result<()> {
    choose_tree_scoped(
        merged,
        source,
        path,
        build,
        source_paths,
        &super::ignore::Rules::read(merged)?,
    )
}
pub fn choose_tree_scoped(
    merged: &Path,
    source: &Path,
    path: &str,
    build: &Build,
    source_paths: &BTreeSet<String>,
    rules: &super::ignore::Rules,
) -> Result<()> {
    let prefix = format!("{path}/");
    let files: Vec<_> = scan_scoped(source, build, false, source_paths, rules)?
        .into_iter()
        .filter(|f| {
            !super::ignore::is_rule_file(&f.path) && (f.path == path || f.path.starts_with(&prefix))
        })
        .collect();
    remove_merged_path(merged, path)?;
    copy_snapshot(source, merged, &files)?;
    rules.write(merged)?;
    clear_conflict_artifacts(merged, path)
}

#[derive(Serialize, Deserialize)]
struct Journal {
    before: Vec<File>,
    after: Vec<File>,
    applied: Vec<String>,
    #[serde(default)]
    backups: BTreeMap<String, String>,
    #[serde(default)]
    restoring: BTreeMap<String, RestoreStep>,
}

#[derive(Clone, Serialize, Deserialize)]
struct RestoreStep {
    expected: Option<File>,
    desired: Option<File>,
    source: PathBuf,
    backup: String,
}

fn file_state(path: &Path, relative: &str) -> Result<Option<File>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None)
        }
        Err(e) => return Err(io(e)),
    };
    if !meta.is_file() {
        return Err(fail("LOCAL_CHANGED", "文件已变为目录或符号链接。"));
    }
    let mode = default_mode();
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 != 0 {
            "100755".into()
        } else {
            mode
        }
    };
    Ok(Some(File {
        path: relative.into(),
        sha256: digest(&std::fs::read(path).map_err(io)?),
        size: meta.len(),
        mode,
    }))
}

/// Keep backups and a journal until every conditional write completes. Recovery
/// refuses to overwrite a file edited since the interrupted write.
#[cfg(test)]
pub fn apply(
    root: &Path,
    before_root: &Path,
    after_root: &Path,
    dir: &Path,
    build: &Build,
    source_paths: &BTreeSet<String>,
) -> Result<()> {
    apply_scoped(
        root,
        before_root,
        after_root,
        dir,
        build,
        source_paths,
        &super::ignore::Rules::read(after_root)?,
    )
}
pub fn apply_scoped(
    root: &Path,
    before_root: &Path,
    after_root: &Path,
    dir: &Path,
    build: &Build,
    source_paths: &BTreeSet<String>,
    rules: &super::ignore::Rules,
) -> Result<()> {
    let before = scan_scoped(before_root, build, false, source_paths, rules)?;
    let after = scan_scoped(after_root, build, false, source_paths, rules)?;
    let current = scan_scoped(root, build, false, source_paths, rules)?;
    if current == after {
        return Ok(());
    }
    if current != before {
        return Err(fail("LOCAL_CHANGED", "本地文件已变化，请重新拉取并合并。"));
    }
    let mut journal = Journal {
        before,
        after,
        applied: vec![],
        backups: BTreeMap::new(),
        restoring: BTreeMap::new(),
    };
    let old: BTreeMap<_, _> = journal
        .before
        .iter()
        .map(|f| (f.path.clone(), f.clone()))
        .collect();
    let new: BTreeMap<_, _> = journal
        .after
        .iter()
        .map(|f| (f.path.clone(), f.clone()))
        .collect();
    let paths: BTreeSet<_> = old.keys().chain(new.keys()).cloned().collect();
    let mut paths: Vec<_> = paths.into_iter().collect();
    // Delete children before replacing a directory with a file. Only empty
    // directories are removed, so excluded/untracked contents stay protected.
    paths.sort_by(|a, b| {
        new.contains_key(a)
            .cmp(&new.contains_key(b))
            .then_with(|| b.len().cmp(&a.len()))
    });
    let journal_file = dir.join("apply.json");
    for path in paths {
        if old.get(&path) == new.get(&path) {
            continue;
        }
        // Write-ahead: recovery can distinguish old bytes, new bytes, and user edits.
        journal.applied.push(path.clone());
        prepare_empty_download_recovery(dir)?;
        let backup = recovery_path(root)?;
        journal.backups.insert(
            path.clone(),
            backup
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        );
        super::save(&journal_file, &journal)?;
        conditional_write(
            root,
            &path,
            old.get(&path),
            new.get(&path),
            &after_root.join(&path),
            &backup,
            !dir.join(EMPTY_DOWNLOAD).exists(),
        )?;
    }
    record_empty_download(dir, &journal, &journal.after, true)?;
    if journal_file.exists() {
        std::fs::remove_file(journal_file).map_err(io)?;
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalChanges {
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub deleted: Vec<String>,
}

/// Persist the empty baseline and only paths owned by this download. Recovery
/// may leave empty parent directories and exact backup paths from its journal.
#[derive(Default, Serialize, Deserialize)]
struct EmptyDownload {
    #[serde(default)]
    completed: bool,
    expected: Vec<File>,
    recovery_paths: BTreeSet<String>,
    directories: BTreeSet<String>,
}
const EMPTY_DOWNLOAD: &str = "empty-download.json";

fn prepare_empty_download_recovery(dir: &Path) -> Result<()> {
    let marker = dir.join(EMPTY_DOWNLOAD);
    if marker.exists() {
        let mut checkpoint: EmptyDownload = super::load(&marker)?;
        checkpoint
            .directories
            .extend([".gear-zero".into(), ".gear-zero/sync-recovery".into()]);
        super::save(&marker, &checkpoint)?;
    }
    Ok(())
}

fn record_empty_download(
    dir: &Path,
    journal: &Journal,
    expected: &[File],
    completed: bool,
) -> Result<()> {
    let marker = dir.join(EMPTY_DOWNLOAD);
    if !marker.exists() {
        return Ok(());
    }
    let mut checkpoint: EmptyDownload = super::load(&marker)?;
    checkpoint.expected = expected.to_vec();
    checkpoint.completed = completed;
    checkpoint
        .recovery_paths
        .extend(journal.backups.values().cloned());
    checkpoint
        .recovery_paths
        .extend(journal.restoring.values().map(|step| step.backup.clone()));
    for path in journal
        .after
        .iter()
        .map(|f| &f.path)
        .chain(checkpoint.recovery_paths.iter())
    {
        let mut parent = path.as_str();
        while let Some((ancestor, _)) = parent.rsplit_once('/') {
            checkpoint.directories.insert(ancestor.to_owned());
            parent = ancestor;
        }
    }
    super::save(&marker, &checkpoint)
}

pub fn check_empty_download(root: &Path, dir: &Path) -> Result<()> {
    let marker = dir.join(EMPTY_DOWNLOAD);
    if !marker.exists() {
        super::save(&marker, &EmptyDownload::default())?;
    }
    let checkpoint: EmptyDownload = super::load(&marker)?;
    let changed = || {
        fail(
            "LOCAL_CHANGED",
            "下载目录已变化，请保留本地文件并选择空目录或新建子目录。",
        )
    };
    let metadata = std::fs::symlink_metadata(root).map_err(io)?;
    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || root.canonicalize().map_err(io)? != root
    {
        return Err(changed());
    }
    if checkpoint.completed {
        return Ok(()); // Only metadata remains; user edits must not trigger another write.
    }
    let expected: BTreeMap<_, _> = checkpoint
        .expected
        .iter()
        .map(|f| (f.path.as_str(), f))
        .collect();
    let mut found = BTreeSet::new();
    let mut directories = vec![String::new()];
    while let Some(relative) = directories.pop() {
        for entry in std::fs::read_dir(root.join(&relative)).map_err(io)? {
            let entry = entry.map_err(io)?;
            let name = entry.file_name().into_string().map_err(|_| changed())?;
            let path = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            let kind = entry.file_type().map_err(io)?;
            if kind.is_dir() && checkpoint.directories.contains(&path) {
                directories.push(path);
            } else if kind.is_file() && checkpoint.recovery_paths.contains(&path) {
                // Never rewrite recovery bytes, including concurrent user saves.
            } else if kind.is_file()
                && expected.get(path.as_str()).is_some_and(|file| {
                    file_state(&entry.path(), &path)
                        .is_ok_and(|actual| actual.as_ref() == Some(*file))
                })
            {
                found.insert(path);
            } else {
                return Err(changed());
            }
        }
    }
    if found.len() != expected.len() {
        return Err(changed());
    }
    Ok(())
}

pub fn apply_empty_download(
    root: &Path,
    after_root: &Path,
    dir: &Path,
    build: &Build,
    source_paths: &BTreeSet<String>,
    rules: &super::ignore::Rules,
) -> Result<LocalChanges> {
    check_empty_download(root, dir)?;
    let checkpoint: EmptyDownload = super::load(&dir.join(EMPTY_DOWNLOAD))?;
    let files = scan_scoped(after_root, build, false, source_paths, rules)?;
    if !checkpoint.completed {
        let before = dir.join("empty-download-before");
        std::fs::create_dir_all(&before).map_err(io)?;
        apply_scoped(root, &before, after_root, dir, build, source_paths, rules)?;
        if files.is_empty() {
            let mut checkpoint: EmptyDownload = super::load(&dir.join(EMPTY_DOWNLOAD))?;
            checkpoint.completed = true;
            super::save(&dir.join(EMPTY_DOWNLOAD), &checkpoint)?;
        }
    } else if checkpoint.expected != files {
        return Err(fail("SNAPSHOT_CHANGED", "合并快照已变化。"));
    }
    Ok(LocalChanges {
        added: files.into_iter().map(|f| f.path).collect(),
        ..Default::default()
    })
}

/// Replace every managed local file with a cloud snapshot while preserving
/// ignored and protected content. The current managed tree is captured as the
/// write-ahead baseline so the existing journaled writer can still detect an
/// editor racing the replacement and recover after interruption.
pub fn overwrite_scoped(
    root: &Path,
    after_root: &Path,
    dir: &Path,
    build: &Build,
    source_paths: &BTreeSet<String>,
    rules: &super::ignore::Rules,
) -> Result<LocalChanges> {
    let result_file = dir.join("local-sync-before.json");
    let mut original: BTreeMap<String, Option<File>> = if result_file.exists() {
        super::load(&result_file).map_err(|_| {
            fail(
                "LOCAL_SYNC_RESULT_READ",
                "无法读取本次变更统计。已有本地文件和恢复备份均保留；请取消本轮任务后重新拉取。",
            )
        })?
    } else {
        BTreeMap::new()
    };
    let before_root = dir.join("overwrite-before");
    if before_root.exists() {
        std::fs::remove_dir_all(&before_root).map_err(io)?;
    }
    copy_snapshot(
        root,
        &before_root,
        &scan_scoped(root, build, false, source_paths, rules)?,
    )?;
    let before: BTreeMap<_, _> = scan_scoped(&before_root, build, false, source_paths, rules)?
        .into_iter()
        .map(|f| (f.path.clone(), f))
        .collect();
    let after: BTreeMap<_, _> = scan_scoped(after_root, build, false, source_paths, rules)?
        .into_iter()
        .map(|f| (f.path.clone(), f))
        .collect();
    // The recovery baseline above is refreshed on retry. Keep the earliest
    // pre-write state for each changed path separately, so a retry after a
    // successful write (but failed base save) cannot turn the result into zero.
    // Newly encountered edits during a retry also belong to this operation.
    for path in before.keys().chain(after.keys()) {
        if before.get(path) != after.get(path) {
            original
                .entry(path.clone())
                .or_insert_with(|| before.get(path).cloned());
        }
    }
    super::save(&result_file, &original)?;
    apply_scoped(
        root,
        &before_root,
        after_root,
        dir,
        build,
        source_paths,
        rules,
    )?;
    let mut changes = LocalChanges::default();
    for (path, old) in original {
        let new = after.get(&path);
        if old.as_ref() == new {
            continue;
        }
        if old.is_none() {
            changes.added.push(path);
        } else if new.is_none() {
            changes.deleted.push(path);
        } else {
            changes.modified.push(path);
        }
    }
    Ok(changes)
}
fn conditional_write(
    root: &Path,
    path: &str,
    old: Option<&File>,
    new: Option<&File>,
    source: &Path,
    backup: &Path,
    allow_empty_directory_replacement: bool,
) -> Result<()> {
    safe(path)?;
    let target = root.join(path);
    if target.exists() {
        contained(root, path)?;
        if target.is_dir() && old.is_none() {
            if !allow_empty_directory_replacement {
                return Err(fail("LOCAL_CHANGED", &format!("文件已变化：{path}")));
            }
            std::fs::remove_dir(&target).map_err(io)?;
        } else if file_state(&target, path)?.as_ref() != old {
            return Err(fail("LOCAL_CHANGED", &format!("文件已变化：{path}")));
        }
    } else if old.is_some() {
        return Err(fail("LOCAL_CHANGED", &format!("文件已删除：{path}")));
    }
    if let Some(new) = new {
        // Resolve each existing parent before creating any missing directories.
        let mut parent = root.to_owned();
        for part in path.split('/').take(path.split('/').count() - 1) {
            parent.push(part);
            if parent.exists()
                && std::fs::symlink_metadata(&parent)
                    .map_err(io)?
                    .file_type()
                    .is_symlink()
            {
                return Err(fail("SYMLINK", "写回目录含符号链接。"));
            }
            std::fs::create_dir_all(&parent).map_err(io)?;
        }
        let data = std::fs::read(source).map_err(io)?;
        if digest(&data) != new.sha256 {
            return Err(fail("SNAPSHOT_CHANGED", "合并快照已变化。"));
        }
        std::fs::write(backup, data).map_err(io)?;
        set_mode(backup, &new.mode)?;
        // Stage before the final check. The atomic exchange retains the exact
        // displaced inode, including an editor save racing this check.
        if let Some(old) = old {
            contained(root, path)?;
            if file_state(&target, path)?.as_ref() != Some(old) {
                return Err(fail("LOCAL_CHANGED", &format!("文件已变化：{path}")));
            }
            #[cfg(target_os = "macos")]
            rustix::fs::renameat_with(
                rustix::fs::CWD,
                backup,
                rustix::fs::CWD,
                &target,
                rustix::fs::RenameFlags::EXCHANGE,
            )
            .map_err(|e| io(e.into()))?;
            #[cfg(not(target_os = "macos"))]
            {
                std::fs::rename(&target, backup.with_extension("old")).map_err(io)?;
                std::fs::rename(backup, &target).map_err(io)?;
                std::fs::rename(backup.with_extension("old"), backup).map_err(io)?;
            }
            if file_state(backup, path)?.as_ref() != Some(old) {
                return Err(fail(
                    "LOCAL_CHANGED",
                    &format!("检测到并发保存；更新的原文件已保留，请恢复：{path}"),
                ));
            }
        } else {
            // Linking cannot overwrite a file created since the earlier scan.
            std::fs::hard_link(backup, &target).map_err(io)?;
            std::fs::remove_file(backup).map_err(io)?;
        }
    } else {
        std::fs::rename(&target, backup).map_err(io)?;
        if file_state(backup, path)?.as_ref() != old {
            let _ = std::fs::hard_link(backup, &target);
            return Err(fail(
                "LOCAL_CHANGED",
                &format!("检测到并发保存；原文件已保留，请恢复：{path}"),
            ));
        }
        let mut parent = target.parent();
        while let Some(path) = parent.filter(|p| *p != root) {
            if std::fs::remove_dir(path).is_err() {
                break;
            }
            parent = path.parent();
        }
    }
    Ok(())
}
fn recovery_path(root: &Path) -> Result<PathBuf> {
    let mut directory = root.to_owned();
    for name in [".gear-zero", "sync-recovery"] {
        directory.push(name);
        if let Ok(meta) = std::fs::symlink_metadata(&directory) {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return Err(fail("RECOVERY_PATH", "恢复目录必须是项目内普通目录。"));
            }
        }
        std::fs::create_dir_all(&directory).map_err(io)?;
    }
    Ok(directory.join(uuid::Uuid::new_v4().simple().to_string()))
}
pub fn recover(root: &Path, before_root: &Path, dir: &Path) -> Result<()> {
    let file = dir.join("apply.json");
    if !file.exists() {
        return Ok(());
    }
    let mut journal: Journal = super::load(&file)?;
    let paths = journal.applied.clone();
    for path in paths.iter().rev() {
        safe(path)?;
        let before = journal.before.iter().find(|f| &f.path == path).cloned();
        let mut expected = journal.after.iter().find(|f| &f.path == path).cloned();
        let restored_directory = before.is_none()
            && journal
                .before
                .iter()
                .any(|f| f.path.starts_with(&format!("{path}/")))
            && std::fs::symlink_metadata(root.join(path)).is_ok_and(|meta| meta.is_dir());
        let actual = if restored_directory {
            None
        } else {
            file_state(&root.join(path), path)?
        };
        let checked_backup = |relative: &str| -> Result<PathBuf> {
            let parts: Vec<_> = relative.split('/').collect();
            if parts.len() != 3
                || parts[0] != ".gear-zero"
                || parts[1] != "sync-recovery"
                || parts[2].len() != 32
                || !parts[2].bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(fail("RECOVERY_PATH", "恢复记录损坏。"));
            }
            let backup = root.join(relative);
            let mut checked = root.to_owned();
            for part in parts {
                checked.push(part);
                if let Ok(meta) = std::fs::symlink_metadata(&checked) {
                    if meta.file_type().is_symlink() {
                        return Err(fail("RECOVERY_PATH", "恢复路径含符号链接。"));
                    }
                }
            }
            Ok(backup)
        };
        let mut restored = before.clone();
        let mut source = before_root.join(path);
        if let Some(step) = journal.restoring.get(path) {
            // A recovery is itself a write-ahead operation. If its exchange
            // displaced another editor save, retain that exact file as the
            // next desired state, even across a second daemon interruption.
            let backup = checked_backup(&step.backup)?;
            let displaced = file_state(&backup, path)?;
            if actual == step.desired {
                if displaced == step.expected || displaced == step.desired || displaced.is_none() {
                    continue;
                }
                expected = step.desired.clone();
                restored = displaced;
                source = backup;
            } else if actual == step.expected {
                expected = step.expected.clone();
                restored = step.desired.clone();
                // A step's source is either a backup inside the project or this operation's own
                // snapshot, `before_root/<path>`. The snapshot one is re-derived rather than read:
                // the journal holds it as an absolute path, and the `cadre.` id rename moves the
                // whole state directory it pointed into.
                source = if step.source.starts_with(root) {
                    step.source.clone()
                } else {
                    before_root.join(path)
                };
            } else {
                return Err(fail(
                    "LOCAL_CHANGED",
                    &format!("恢复期间文件再次变化，已保留备份：{path}"),
                ));
            }
        } else {
            if actual == before {
                continue;
            }
            if before.is_some() {
                if let Some(relative) = journal.backups.get(path) {
                    let backup = checked_backup(relative)?;
                    if let Some(displaced) = file_state(&backup, path)? {
                        restored = Some(displaced);
                        source = backup;
                    }
                }
            }
            if actual == restored {
                continue;
            }
        }
        let backup = recovery_path(root)?;
        journal.restoring.insert(
            path.clone(),
            RestoreStep {
                expected: expected.clone(),
                desired: restored.clone(),
                source: source.clone(),
                backup: backup
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            },
        );
        super::save(&file, &journal)?;
        conditional_write(
            root,
            path,
            expected.as_ref(),
            restored.as_ref(),
            &source,
            &backup,
            !dir.join(EMPTY_DOWNLOAD).exists(),
        )?;
    }
    record_empty_download(dir, &journal, &journal.before, false)?;
    std::fs::remove_file(file).map_err(io)?;
    Ok(())
}
