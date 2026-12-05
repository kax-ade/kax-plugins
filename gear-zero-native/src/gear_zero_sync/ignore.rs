//! Project .gitignore files, evaluated in-process.
//! Neither Git nor the user's index participates.
use super::{fail, project, project::Build, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
};

pub const FILE: &str = ".gitignore";
pub const MAX_BYTES: u64 = 16 * 1024;
pub fn is_rule_file(path: &str) -> bool {
    path.rsplit('/').next() == Some(FILE)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rules {
    pub files: BTreeMap<String, String>,
}

impl Rules {
    /// Upload admission only: downloads and historical merge inputs may have no rules.
    pub fn require_upload(&self) -> Result<()> {
        self.validate()?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        if self.files.len() > 256
            || self.files.values().map(String::len).sum::<usize>() > 256 * 1024
        {
            return Err(fail(
                "IGNORE_LIMIT",
                ".gitignore 规则最多 256 份、合计 256 KiB。",
            ));
        }
        let mut spellings = BTreeMap::new();
        for (path, content) in &self.files {
            project::safe(path)?;
            let mut prefix = String::new();
            for part in path.split('/') {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(part);
                if spellings
                    .insert(prefix.to_lowercase(), prefix.clone())
                    .is_some_and(|old| old != prefix)
                {
                    return Err(fail(
                        "CASE_COLLISION",
                        ".gitignore 路径仅大小写不同，无法安全同步。",
                    ));
                }
            }
            if !is_rule_file(path) || content.len() as u64 > MAX_BYTES || content.contains('\0') {
                return Err(fail(
                    "IGNORE_INVALID",
                    &format!("{path} 必须是小于等于 16 KiB、不含 NUL 的 UTF-8 .gitignore 文件。"),
                ));
            }
        }
        Ok(())
    }

    pub fn read(root: &Path) -> Result<Self> {
        Self::discover(root, None, None)
    }

    pub fn read_for(root: &Path, build: &Build, tracked: &BTreeSet<String>) -> Result<Self> {
        Self::discover(root, Some((build, tracked)), None)
    }

    pub fn read_guided(
        root: &Path,
        build: &Build,
        tracked: &BTreeSet<String>,
        guide: &Rules,
    ) -> Result<Self> {
        Self::discover(root, Some((build, tracked)), Some(guide))
    }

    /// Pinned local inputs include rule files that re-entered from an ignored directory.
    pub fn read_fixed(
        root: &Path,
        build: &Build,
        tracked: &BTreeSet<String>,
        pinned: &Rules,
    ) -> Result<Self> {
        let mut result = Self::read_for(root, build, tracked)?;
        for path in pinned.files.keys() {
            if let Some(content) = read_file(root, path)? {
                result.files.insert(path.clone(), content);
            }
        }
        result.validate()?;
        Ok(result)
    }

    fn discover(
        root: &Path,
        source: Option<(&Build, &BTreeSet<String>)>,
        guide: Option<&Rules>,
    ) -> Result<Self> {
        if !root.exists() {
            return Ok(Self::default());
        }
        let mut rules = Self::default();
        let mut effective = guide.cloned().unwrap_or_default();
        let mut matcher = Matcher::new(&effective)?;
        let mut queue = vec![root.to_owned()];
        let mut visited = 0;
        while let Some(dir) = queue.pop() {
            let entries = std::fs::read_dir(&dir)
                .map_err(project::io)?
                .collect::<std::io::Result<Vec<_>>>()
                .map_err(project::io)?;
            if let Some(entry) = entries.iter().find(|e| e.file_name() == FILE) {
                let path = entry
                    .path()
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let content = read_file(root, &path)?
                    .ok_or_else(|| fail("IGNORE_CHANGED", "规则文件已变化，请重新检查。"))?;
                rules.files.insert(path.clone(), content.clone());
                rules.validate()?;
                if guide.is_none_or(|g| !g.files.contains_key(&path)) {
                    effective.files.insert(path, content);
                }
                // check-ignore caches directory rules; restart when a file is discovered.
                matcher = Matcher::new(&effective)?;
            }
            for entry in entries {
                visited += 1;
                if visited > 100000 {
                    return Err(fail(
                        "IGNORE_SCAN_LIMIT",
                        "规则检查超过 100000 个目录项，请先整理项目。",
                    ));
                }
                if !entry.file_type().map_err(project::io)?.is_dir() {
                    continue;
                }
                let path = entry.path();
                let relative = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if project::safe(&relative).is_err() || matcher.excludes(&relative, true)? {
                    continue;
                }
                if source.is_some_and(|(build, tracked)| {
                    !project::selected_source(&relative, build, tracked)
                }) && !effective
                    .files
                    .keys()
                    .any(|p| p.starts_with(&format!("{relative}/")))
                {
                    continue;
                }
                if relative.split('/').count() > 32 {
                    return Err(fail("PROJECT_TOO_DEEP", "项目目录过深。"));
                }
                queue.push(path);
            }
        }
        Ok(rules)
    }

    /// Nested rules below an ignored parent do not participate.
    pub fn normalized(mut self) -> Result<Self> {
        let mut matcher = Matcher::new(&self)?;
        let mut remove = Vec::new();
        for path in self.files.keys() {
            if let Some((parent, _)) = path.rsplit_once('/') {
                if matcher.excludes(parent, true)? {
                    remove.push(path.clone());
                }
            }
        }
        for path in remove {
            self.files.remove(&path);
        }
        Ok(self)
    }

    /// Disposable snapshots only; user files always use the writeback journal.
    pub fn write(&self, root: &Path) -> Result<()> {
        self.validate()?;
        for path in Self::read(root)?.files.keys() {
            if !self.files.contains_key(path) {
                std::fs::remove_file(root.join(path)).map_err(project::io)?;
            }
        }
        for (path, content) in &self.files {
            let target = root.join(path);
            std::fs::create_dir_all(target.parent().unwrap()).map_err(project::io)?;
            std::fs::write(target, content).map_err(project::io)?;
        }
        Ok(())
    }
}

/// Check just the root file before enumerating potentially large source trees.
pub fn require_upload(root: &Path) -> Result<()> {
    let files = read_file(root, FILE)?
        .map(|content| (FILE.into(), content))
        .into_iter()
        .collect();
    Rules { files }.require_upload()
}

/// A resumed upload must use the reviewed rules from its frozen source, not a
/// newly added local .gitignore. Playable/reference files have independent lists.
pub fn validate_upload(
    root: &Path,
    build: &Build,
    tracked: &BTreeSet<String>,
    manifest: &serde_json::Value,
    scope: Option<&super::scope::Scope>,
) -> Result<()> {
    if manifest["mode"] == "source" && manifest["sourceIgnore"].is_null() {
        // Old source-only imports keep the protocol they were created with.
        // Verify the frozen files without introducing today's ignore contract.
        let files = manifest["files"]
            .as_array()
            .ok_or_else(|| fail("MANIFEST", "源码清单损坏。"))?;
        let mut expected: Vec<project::File> = files
            .iter()
            .filter(|f| f["kind"] == "source")
            .map(|f| {
                serde_json::from_value(f.clone()).map_err(|_| fail("MANIFEST", "源码清单损坏。"))
            })
            .collect::<Result<_>>()?;
        expected.sort_by(|a, b| a.path.cmp(&b.path));
        if expected != project::scan_scoped(root, build, false, tracked, &Rules::default())? {
            return Err(fail(
                "SNAPSHOT_CHANGED",
                "旧源码任务的冻结文件已变化，请恢复原快照后重试。",
            ));
        }
        return Ok(());
    }
    let check = || {
        require_upload(root)?;
        let rules = Rules::read_for(root, build, tracked)?;
        if manifest["sourceIgnore"]["version"] != 1
            || manifest["sourceIgnore"]["gitignores"] != serde_json::json!(rules.files)
        {
            return Err(fail("IGNORE_SCOPE", "上传清单与冻结源码的排除规则不一致。"));
        }
        if scope
            .is_some_and(|scope| !scope.confirmed || scope.manifest() != manifest["sourceIgnore"])
        {
            return Err(fail("IGNORE_SCOPE", "上传清单与已确认的排除范围不一致。"));
        }
        let excluded: Vec<String> =
            serde_json::from_value(manifest["sourceIgnore"]["excludedPaths"].clone())
                .map_err(|_| fail("IGNORE_SCOPE", "上传清单的排除路径无效。"))?;
        let mut matcher = Matcher::new(&rules)?;
        let mut paths = BTreeSet::new();
        for path in &excluded {
            project::safe(path)?;
            if !paths.insert(path) || !matcher.excludes(path, false)? {
                return Err(fail("IGNORE_SCOPE", "上传清单的排除路径与冻结规则不一致。"));
            }
        }
        let files = manifest["files"]
            .as_array()
            .ok_or_else(|| fail("MANIFEST", "上传清单损坏。"))?;
        let mut source: Vec<project::File> = files
            .iter()
            .filter(|f| f["kind"] == "source")
            .map(|file| {
                serde_json::from_value(file.clone()).map_err(|_| fail("MANIFEST", "源码清单无效。"))
            })
            .collect::<Result<_>>()?;
        source.sort_by(|a, b| a.path.cmp(&b.path));
        // Reuse the scanner's fixed safety filters, Git matcher, hashes and modes.
        // This also catches files omitted from the manifest and duplicate entries.
        if source != project::scan_scoped(root, build, false, tracked, &rules)? {
            return Err(fail("SNAPSHOT_CHANGED", "冻结源码与上传清单不一致。"));
        }
        Ok(())
    };
    check().map_err(|error: super::Error| {
        fail(
            &error.code,
            &format!("{} 请取消本轮任务、补齐规则后重新上传。", error.message),
        )
    })
}

fn read_file(root: &Path, path: &str) -> Result<Option<String>> {
    project::safe(path)?;
    let mut target = root.to_owned();
    for part in path.split('/') {
        target.push(part);
        let metadata = match std::fs::symlink_metadata(&target) {
            Ok(value) => value,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(project::io(error)),
        };
        if metadata.is_symlink() || (target != root.join(path) && !metadata.is_dir()) {
            return Err(fail(
                "IGNORE_INVALID",
                "规则文件不能经过符号链接或非目录路径。",
            ));
        }
        if target == root.join(path) && (!metadata.is_file() || metadata.len() > MAX_BYTES) {
            return Err(fail(
                "IGNORE_INVALID",
                ".gitignore 必须是小于等于 16 KiB 的普通 UTF-8 文件。",
            ));
        }
    }
    let mut bytes = Vec::new();
    std::fs::File::open(target)
        .map_err(project::io)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(project::io)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(fail("IGNORE_LIMIT", ".gitignore 超过 16 KiB。"));
    }
    let content = String::from_utf8(bytes)
        .map_err(|_| fail("IGNORE_INVALID", ".gitignore 必须使用 UTF-8 编码。"))?;
    Ok(Some(content))
}

#[derive(Clone)]
struct Pattern {
    base: String,
    text: String,
    negated: bool,
    directory: bool,
    slash: bool,
}
pub struct Matcher {
    patterns: Vec<Pattern>,
    controls: BTreeSet<String>,
}
impl Matcher {
    pub fn new(rules: &Rules) -> Result<Self> {
        rules.validate()?;
        let mut patterns = Vec::new();
        for (path, content) in &rules.files {
            let base = path
                .rsplit_once('/')
                .map(|(p, _)| p)
                .unwrap_or("")
                .to_owned();
            for raw in content.lines() {
                let mut line = raw.to_owned();
                while matches!(line.as_bytes().last(), Some(b' ' | b'\t')) {
                    let mut slashes = 0;
                    for byte in line.as_bytes().iter().rev().skip(1) {
                        if *byte == b'\\' {
                            slashes += 1;
                        } else {
                            break;
                        }
                    }
                    if slashes % 2 == 1 {
                        break;
                    }
                    line.pop();
                }
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let negated = line.starts_with('!') && !line.starts_with("\\!");
                if negated {
                    line.remove(0);
                }
                if line.starts_with('\\')
                    && line
                        .as_bytes()
                        .get(1)
                        .is_some_and(|b| *b == b'#' || *b == b'!')
                {
                    line.remove(0);
                }
                let directory = line.ends_with('/');
                if directory {
                    line.pop();
                }
                let anchored = line.starts_with('/');
                if anchored {
                    line.remove(0);
                }
                let text = line.replace("\\ ", " ");
                if !text.is_empty() {
                    patterns.push(Pattern {
                        base: base.clone(),
                        slash: anchored || text.contains('/'),
                        text,
                        negated,
                        directory,
                    });
                }
            }
        }
        Ok(Self {
            patterns,
            controls: rules.files.keys().cloned().collect(),
        })
    }
    pub fn excludes(&mut self, path: &str, directory: bool) -> Result<bool> {
        if !directory && (self.controls.contains(path) || path == project::CONFIG) {
            return Ok(false);
        }
        if project::safe(path).is_err() {
            return Ok(false);
        }
        let mut ignored = false;
        for rule in &self.patterns {
            let relative = if rule.base.is_empty() {
                path
            } else if path == rule.base {
                ""
            } else if let Some(rest) = path.strip_prefix(&format!("{}/", rule.base)) {
                rest
            } else {
                continue;
            };
            let matched = if rule.directory {
                let mut prefix = String::new();
                relative.split('/').enumerate().any(|(index, part)| {
                    if index > 0 {
                        prefix.push('/');
                    }
                    prefix.push_str(part);
                    glob_match(&rule.text, &prefix)
                })
            } else if rule.slash {
                glob_match(&rule.text, relative)
            } else {
                relative.split('/').any(|part| glob_match(&rule.text, part))
            };
            if matched {
                ignored = !rule.negated;
            }
        }
        Ok(ignored)
    }
}

fn glob_match(pattern: &str, value: &str) -> bool {
    fn rec(p: &[u8], v: &[u8]) -> bool {
        if p.is_empty() {
            return v.is_empty();
        }
        match p[0] {
            b'*' => {
                if p.get(1) == Some(&b'*') {
                    rec(&p[2..], v) || (!v.is_empty() && rec(p, &v[1..]))
                } else {
                    rec(&p[1..], v) || (!v.is_empty() && v[0] != b'/' && rec(p, &v[1..]))
                }
            }
            b'?' => !v.is_empty() && v[0] != b'/' && rec(&p[1..], &v[1..]),
            c => !v.is_empty() && c == v[0] && rec(&p[1..], &v[1..]),
        }
    }
    rec(pattern.as_bytes(), value.as_bytes())
}

/// Independent edits to different rule files combine before source merging.
pub fn reconcile(base: &Rules, local: &Rules, cloud: &Rules) -> (Rules, Vec<String>) {
    let mut result = Rules::default();
    let mut conflicts = Vec::new();
    let paths: BTreeSet<_> = base
        .files
        .keys()
        .chain(local.files.keys())
        .chain(cloud.files.keys())
        .collect();
    for path in paths {
        let (b, l, c) = (
            base.files.get(path),
            local.files.get(path),
            cloud.files.get(path),
        );
        let chosen = if l == c || c == b {
            l
        } else if l == b {
            c
        } else {
            conflicts.push(path.clone());
            l
        };
        if let Some(content) = chosen {
            result.files.insert(path.clone(), content.clone());
        }
    }
    (result, conflicts)
}

/// Bounded preview stats may descend into excluded directories; synchronization prunes them.
pub fn stats(
    root: &Path,
    rules: &Rules,
    build: &Build,
    tracked: &BTreeSet<String>,
) -> Result<serde_json::Value> {
    let mut matcher = Matcher::new(rules)?;
    let (mut files, mut bytes, mut visited) = (0u64, 0u64, 0u64);
    let mut queue = vec![(root.to_owned(), false)];
    let mut unreadable = false;
    while let Some((dir, parent_ignored)) = queue.pop() {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => {
                unreadable = true;
                continue;
            }
        };
        for entry in entries {
            visited += 1;
            if visited > 100000 {
                return Ok(
                    serde_json::json!({"excludedFiles":files,"bytes":bytes,"truncated":true,"unreadable":unreadable}),
                );
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    unreadable = true;
                    continue;
                }
            };
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) => {
                    unreadable = true;
                    continue;
                }
            };
            let excluded = parent_ignored
                || project::safe(&rel).is_err()
                || matcher.excludes(&rel, kind.is_dir())?
                || !project::selected_source(&rel, build, tracked);
            if kind.is_dir() {
                if excluded || project::selected_source(&rel, build, tracked) {
                    queue.push((path, excluded));
                }
            } else if kind.is_file() && excluded {
                files += 1;
                match entry.metadata() {
                    Ok(metadata) => bytes = bytes.saturating_add(metadata.len()),
                    Err(_) => unreadable = true,
                }
            }
        }
    }
    Ok(
        serde_json::json!({"excludedFiles":files,"bytes":bytes,"truncated":unreadable,"unreadable":unreadable}),
    )
}
