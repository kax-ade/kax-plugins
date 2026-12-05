use super::*;

pub(crate) fn sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}
pub(crate) async fn run(root: &Path, args: &[&str]) -> Result<String> {
    run_with_index(root, args, None).await
}
pub(crate) async fn run_index(root: &Path, index: &Path, args: &[&str]) -> Result<String> {
    run_with_index(root, args, Some(index)).await
}
async fn run_with_index(root: &Path, args: &[&str], index: Option<&Path>) -> Result<String> {
    #[cfg(all(test, any(unix, windows)))]
    test_barriers::wait(root, args).await;
    use tokio::io::AsyncReadExt as _;
    let mut command = git_command();
    command
        .current_dir(strip_verbatim_path(root))
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "diff.external=",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "submodule.recurse=false",
        ])
        .args(if args.first() == Some(&"diff") {
            vec!["diff", "--no-ext-diff", "--no-textconv"]
        } else {
            vec![]
        })
        .args(if args.first() == Some(&"diff") {
            &args[1..]
        } else {
            args
        })
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", strip_verbatim_path(index));
    }
    let mut child = command.spawn().map_err(message)?;
    let stdout = child.stdout.take().ok_or("Missing Git output.")?;
    let stderr = child.stderr.take().ok_or("Missing Git diagnostics.")?;
    let read = async move {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut stdout = stdout.take((MAX_BYTES + 1) as u64);
        let mut stderr = stderr.take(4001);
        tokio::try_join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err))
            .map_err(message)?;
        Ok::<_, String>((out, err))
    };
    let output = tokio::time::timeout(std::time::Duration::from_secs(120), read).await;
    let (out, err) = match output {
        Ok(Ok(output)) if output.0.len() <= MAX_BYTES && output.1.len() <= 4000 => output,
        failed => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(match failed {
                Ok(Err(error)) => error,
                Ok(Ok(_)) => {
                    "Git output exceeds the coordinator bound; inspect retained state.".into()
                }
                Err(_) => "Git timed out; the operation remains uncertain.".into(),
            });
        }
    };
    let status = match tokio::time::timeout(std::time::Duration::from_secs(120), child.wait()).await
    {
        Ok(status) => status.map_err(message)?,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err("Git exit timed out; inspect retained state.".into());
        }
    };
    if !status.success() {
        return Err(String::from_utf8_lossy(&err).into_owned());
    }
    String::from_utf8(out).map_err(|_| "Git returned a path that is not UTF-8.".into())
}

pub(crate) async fn head(root: &Path) -> Result<String> {
    let value = run(root, &["rev-parse", "--verify", "HEAD^{commit}"])
        .await?
        .trim()
        .to_owned();
    if !sha(&value) {
        return Err("Git did not report a committed revision.".into());
    }
    Ok(value)
}
pub(crate) async fn branch(root: &Path) -> Result<String> {
    run(root, &["symbolic-ref", "--quiet", "HEAD"])
        .await
        .map(|s| s.trim().to_owned())
        .map_err(|_| "Choose a named branch before coordinating or landing work.".into())
}
pub(crate) async fn operations(root: &Path, allowed_merge: Option<&str>) -> Result<()> {
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
        "BISECT_HEAD",
        "BISECT_START",
        "BISECT_LOG",
    ] {
        let path = run(
            root,
            &["rev-parse", "--path-format=absolute", "--git-path", marker],
        )
        .await?;
        if Path::new(path.trim()).try_exists().map_err(message)? {
            if marker == "MERGE_HEAD"
                && allowed_merge.is_some_and(|expected| {
                    std::fs::read_to_string(path.trim())
                        .is_ok_and(|actual| actual.trim() == expected)
                })
            {
                continue;
            }
            return Err(
                "Finish the outstanding Git operation before this action; its state was retained."
                    .into(),
            );
        }
    }
    if let Some(source) = allowed_merge {
        let actual = run(root, &["rev-parse", "--verify", "MERGE_HEAD"]).await?;
        if actual.trim() != source {
            return Err(
                "The prepared repair merge changed; inspect its retained worktree before dispatch."
                    .into(),
            );
        }
    }
    Ok(())
}

pub(crate) async fn clean(root: &Path) -> Result<()> {
    operations(root, None).await?;
    if !run(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )
    .await?
    .is_empty()
    {
        return Err("This checkout has uncommitted files. Keep or undo them explicitly before this action; no files were reset or committed.".into());
    }
    if !run(root, &["ls-files", "-u", "-z"]).await?.is_empty() {
        return Err("Resolve the outstanding Git merge before this action.".into());
    }
    Ok(())
}
pub(crate) async fn repository(root: &Path) -> Result<DirectoryIdentity> {
    let top = run(root, &["rev-parse", "--show-toplevel"]).await?;
    if DirectoryIdentity::read(Path::new(top.trim()))? != DirectoryIdentity::read(root)? {
        return Err("Open the repository's own root for Project Coordinator. A nested project must be registered separately.".into());
    }
    let common = run(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    DirectoryIdentity::read(Path::new(common.trim()))
}
pub(crate) async fn preserve(root: &Path, thread: Uuid, label: &str, commit: &str) -> Result<()> {
    if !sha(commit)
        || !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-'))
    {
        return Err("Invalid preservation revision.".into());
    }
    run(
        root,
        &[
            "update-ref",
            &format!("refs/cadre/threads/{}/{label}", thread.simple()),
            commit,
        ],
    )
    .await?;
    Ok(())
}
pub(crate) async fn changed(root: &Path, before: &str, after: &str) -> Result<Vec<String>> {
    let mut names = run(root, &["diff", "--name-only", "-z", before, after, "--"])
        .await?
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let dirty = run(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )
    .await?;
    names.extend(
        dirty
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(|s| format!("uncommitted: {s}")),
    );
    if names.len() > 4096 {
        return Err(
            "More than 4,096 changed paths; the checkpoint is incomplete and was not accepted."
                .into(),
        );
    }
    Ok(names)
}
pub(crate) async fn no_nested(root: &Path) -> Result<()> {
    if run(root, &["ls-files", "--stage", "-z"])
        .await?
        .split('\0')
        .any(|row| row.starts_with("160000 "))
    {
        return Err("This repository contains gitlinks/submodules. Their work was retained; nested-repository adoption and landing are not supported yet.".into());
    }
    let mut queue = vec![(root.to_owned(), 0usize)];
    let mut seen = 0usize;
    while let Some((path, depth)) = queue.pop() {
        if depth > 64 {
            return Err("Nested-repository inspection reached its depth bound.".into());
        }
        for item in std::fs::read_dir(&path).map_err(message)? {
            let item = item.map_err(message)?;
            seen += 1;
            if seen > 100_000 {
                return Err("Nested-repository inspection reached its file bound.".into());
            }
            if item.file_name() == ".git.cadre-backup" {
                // Retained original administration is deliberately excluded from the parent
                // tree. It is not an active/invisible nested checkout.
                continue;
            }
            if item.file_name() == ".git" {
                if path != root {
                    return Err("A nested repository was found. It was retained; open that repository separately before coordinating work.".into());
                }
                continue;
            }
            if item.file_type().map_err(message)?.is_dir() {
                queue.push((item.path(), depth + 1));
            }
        }
    }
    Ok(())
}

/// Lock HEAD and its branch before touching the index. Git's prepared ref transaction fences
/// symbolic HEAD changes as well as ref updates; cancellation aborts the transaction and retains
/// the durable uncertainty marker. A failed index update never publishes a new commit.
#[cfg(all(test, any(unix, windows)))]
pub(crate) async fn fast_forward(
    root: &Path,
    before: &str,
    after: &str,
    expected_branch: &str,
) -> Result<()> {
    fast_forward_admitted(root, before, after, expected_branch, None).await
}
#[cfg(all(test, any(unix, windows)))]
pub(crate) async fn fast_forward_admitted(
    root: &Path,
    before: &str,
    after: &str,
    expected_branch: &str,
    admission: Option<&(dyn Fn() -> Result<()> + Send + Sync)>,
) -> Result<()> {
    fast_forward_converted_admitted(root, before, after, expected_branch, admission, None).await
}
pub(crate) async fn fast_forward_converted_admitted(
    root: &Path,
    before: &str,
    after: &str,
    expected_branch: &str,
    admission: Option<&(dyn Fn() -> Result<()> + Send + Sync)>,
    mut conversion: Option<&mut super::nested::Landing>,
) -> Result<()> {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
    let mut command = git_command();
    command
        .args(["-c", "core.hooksPath=/dev/null", "update-ref", "--stdin"])
        .current_dir(strip_verbatim_path(root))
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(message)?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or("Git transaction input unavailable.")?;
    let mut stdout = BufReader::new(
        child
            .stdout
            .take()
            .ok_or("Git transaction output unavailable.")?,
    );
    async fn exchange(
        stdin: &mut tokio::process::ChildStdin,
        stdout: &mut BufReader<tokio::process::ChildStdout>,
        input: &str,
        expected: &str,
    ) -> Result<()> {
        stdin.write_all(input.as_bytes()).await.map_err(message)?;
        stdin.flush().await.map_err(message)?;
        let mut line = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            stdout.read_line(&mut line),
        )
        .await
        .map_err(|_| "Git reference transaction did not settle.".to_owned())?
        .map_err(message)?;
        if line.trim() != expected {
            return Err(
                "Git refused the reference transaction. The checkout was retained for inspection."
                    .into(),
            );
        }
        Ok(())
    }
    let transaction: Result<IndexCustody> = async {
    exchange(&mut stdin, &mut stdout, "start\n", "start: ok").await?;
    exchange(
        &mut stdin,
        &mut stdout,
        &format!("update HEAD {after} {before}\nprepare\n"),
        "prepare: ok",
    )
    .await?;
    if branch(root).await? != expected_branch || head(root).await? != before {
        return Err(
            "The destination changed before its reference lock. No index update was attempted."
                .into(),
        );
    }
    if let Some(nested) = &conversion { nested.validate(root).await?; }
    else { clean(root).await?; }
    if let Some(admit) = admission { admit()?; }
    let index_before = if let Some(nested) = &mut conversion {
        nested.install_conversion(root, admission).await?;
        nested.conversion().to_owned()
    } else { before.to_owned() };
    run(root, &["read-tree", "-m", "-u", &index_before, after]).await?;
    if let Some(nested) = &mut conversion {
        super::nested::fault(root, "files-written")?;
        nested.files_installed()?;
    }
    // Git writers require index.lock. Acquire it after read-tree, then validate both index and
    // worktree while retaining the lock through ref publication.
    let index = run(root, &["rev-parse", "--path-format=absolute", "--git-path", "index"]).await?;
    let index_lock = PathBuf::from(format!("{}.lock", index.trim()));
    let _index_file = std::fs::OpenOptions::new().write(true).create_new(true).open(&index_lock).map_err(message)?;
    let index_custody = IndexCustody(index_lock);
    if !run(root, &["diff", "--cached", "--name-only", after, "--"]).await?.is_empty()
        || !run(root, &["diff", "--name-only", "--"])
        .await?
        .is_empty()
        || !run(root, &["ls-files", "--others", "--exclude-standard"])
            .await?
            .is_empty()
    {
        return Err("The checkout changed during landing. Its index and files were retained; the branch was not advanced.".into());
    }
    exchange(&mut stdin, &mut stdout, "commit\n", "commit: ok").await?;
    Ok(index_custody)
    }.await;
    drop(stdin);
    // EOF asks update-ref to abort an uncommitted prepared transaction and remove its locks.
    let status = match tokio::time::timeout(std::time::Duration::from_secs(10), child.wait()).await
    {
        Ok(status) => status.map_err(message)?,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(
                "Git reference process did not exit; inspect retained Git locks before recovery."
                    .into(),
            );
        }
    };
    let _index_custody = transaction?;
    if !status.success() {
        return Err(
            "Git reference commit has uncertain completion; inspect the retained landing record."
                .into(),
        );
    }
    Ok(())
}

pub(crate) async fn administration(root: &Path) -> Result<DirectoryIdentity> {
    let path = run(root, &["rev-parse", "--absolute-git-dir"]).await?;
    DirectoryIdentity::read(Path::new(path.trim()))
}

struct IndexCustody(PathBuf);
impl Drop for IndexCustody {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn git_command() -> tokio::process::Command {
    let mut command = cadre_process::tokio_command("git");
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    command
}

/// A per-root scheduling barrier for race regressions. It does not change Git's production
/// flags (notably disabled hooks/fsmonitor), command result, filesystem or process environment.
#[cfg(all(test, any(unix, windows)))]
pub(crate) mod test_barriers {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    };
    use tokio::sync::Notify;
    struct State {
        command: String,
        nth: usize,
        calls: AtomicUsize,
        reached: Notify,
        released: Notify,
    }
    fn registry() -> &'static Mutex<HashMap<PathBuf, Arc<State>>> {
        static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, Arc<State>>>> = OnceLock::new();
        REGISTRY.get_or_init(Mutex::default)
    }
    pub struct Barrier {
        root: PathBuf,
        state: Arc<State>,
    }
    impl Barrier {
        #[cfg(any(unix, windows))]
        pub fn install(root: &Path, nth_status: usize) -> Self {
            Self::install_command(root, "status", nth_status)
        }
        pub fn install_command(root: &Path, command: &str, nth: usize) -> Self {
            let root = root.canonicalize().unwrap();
            let state = Arc::new(State {
                command: command.into(),
                nth,
                calls: AtomicUsize::new(0),
                reached: Notify::new(),
                released: Notify::new(),
            });
            assert!(registry()
                .lock()
                .unwrap()
                .insert(root.clone(), state.clone())
                .is_none());
            Self { root, state }
        }
        pub async fn reached(&self) {
            self.state.reached.notified().await;
        }
        pub fn release(&self) {
            self.state.released.notify_one();
        }
    }
    impl Drop for Barrier {
        fn drop(&mut self) {
            registry().lock().unwrap().remove(&self.root);
            self.release();
        }
    }
    pub(super) async fn wait(root: &Path, args: &[&str]) {
        let Ok(root) = root.canonicalize() else {
            return;
        };
        let state = registry().lock().unwrap().get(&root).cloned();
        if let Some(state) = state {
            if !args.contains(&state.command.as_str()) {
                return;
            }
            if state.calls.fetch_add(1, Ordering::SeqCst) + 1 == state.nth {
                state.reached.notify_one();
                state.released.notified().await;
            }
        }
    }
}
