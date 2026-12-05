//! Explicit exact-source builds never reuse mutable workspace source/dependency
//! links. The selected commit is checked out privately, then rechecked after the
//! quoted build. These are provenance receipts, not a sandbox for project code.
use super::super::fs_ops;
use crate::asset_studio::{StudioError, StudioResult};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::{fs::File, io::Read, process::Stdio, time::Duration};
use tokio::io::AsyncReadExt;
fn fail(message: impl Into<String>) -> StudioError {
    StudioError::recoverable("BUILD_EXACT_SOURCE", message)
}
async fn git(root: &File, args: &[&str], limit: usize) -> StudioResult<Vec<u8>> {
    #[cfg(windows)]
    let program = "git";
    #[cfg(not(windows))]
    let program = "/usr/bin/git";
    let mut command = cadre_process::tokio_command_in_directory(program, root)
        .map_err(|e| fail(e.to_string()))?;
    command
        .args(["--no-pager", "--no-optional-locks"])
        .args(args)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(not(windows))]
    command
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/nonexistent")
        .process_group(0);
    #[cfg(windows)]
    {
        if let Some(path) = std::env::var_os("PATH") {
            command.env("PATH", path);
        }
        if let Some(sr) = std::env::var_os("SYSTEMROOT") {
            command.env("SYSTEMROOT", sr);
        }
        command.creation_flags(0x0800_0000);
    }
    let mut child =
        crate::godot_play::runtime::OwnedChild::spawn(command).map_err(|e| fail(e.to_string()))?;
    let stdout = child
        .take_stdout()
        .ok_or_else(|| fail("Missing Git output."))?;
    let result=tokio::time::timeout(Duration::from_secs(30),async {
        let mut bytes=Vec::new();stdout.take(limit as u64+1).read_to_end(&mut bytes).await.map_err(|e|fail(e.to_string()))?;
        if bytes.len()>limit{return Err(fail("Git source metadata exceeds the exact-build budget."));}
        if !child.wait().await.map_err(|e|fail(e.to_string()))?.success(){return Err(fail("Git refused the exact source operation. Use a clean root repository and an available commit."));}
        Ok(bytes)
    }).await;
    match result {
        Ok(Ok(bytes)) => Ok(bytes),
        result => {
            child.kill_group();
            let _ = child.wait().await;
            match result {
                Ok(Err(error)) => Err(error),
                _ => Err(fail("The exact source operation timed out.")),
            }
        }
    }
}
pub(crate) async fn inspect(root: &File) -> StudioResult<String> {
    let path = fs_ops::kernel_path(root).map_err(|e| fail(e.to_string()))?;
    let top = git(root, &["rev-parse", "--show-toplevel"], 8192).await?;
    let top_text = std::str::from_utf8(&top)
        .map_err(|_| fail("Invalid repository path."))?
        .trim_end_matches(['\r', '\n']);
    let top_canon = std::path::Path::new(top_text).canonicalize().map_err(|_| {
        fail("Exact builds require the project directory to be the repository root.")
    })?;
    let root_canon = path.canonicalize().map_err(|_| {
        fail("Exact builds require the project directory to be the repository root.")
    })?;
    if top_canon != root_canon {
        return Err(fail(
            "Exact builds require the project directory to be the repository root.",
        ));
    }
    if !git(
        root,
        &["status", "--porcelain", "--untracked-files=all"],
        65536,
    )
    .await?
    .is_empty()
    {
        return Err(fail("Commit or remove source changes before choosing an exact-source build. Ignored dependencies/exports are not copied."));
    }
    let head = git(root, &["rev-parse", "--verify", "HEAD"], 128).await?;
    let head = String::from_utf8(head)
        .map_err(|_| fail("Invalid Git commit."))?
        .trim()
        .to_owned();
    if ![40, 64].contains(&head.len()) || !head.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(fail("Invalid Git commit."));
    }
    let tree = git(root, &["ls-tree", "-rlz", &head], 2 * 1024 * 1024).await?;
    let mut count = 0;
    let mut bytes = 0u64;
    for row in tree.split(|byte| *byte == 0).filter(|row| !row.is_empty()) {
        count += 1;
        let metadata = row.split(|byte| *byte == b'\t').next().unwrap_or_default();
        let fields: Vec<_> = metadata
            .split(|byte| *byte == b' ')
            .filter(|s| !s.is_empty())
            .collect();
        if fields.len() != 4 || fields[0] != b"100644" && fields[0] != b"100755" {
            return Err(fail(
                "Exact-source builds refuse Git links, symlinks and special source entries.",
            ));
        }
        let size = std::str::from_utf8(fields[3])
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| fail("Invalid source tree size."))?;
        bytes = bytes.saturating_add(size);
        if count > 8192 || size > 128 * 1024 * 1024 || bytes > 512 * 1024 * 1024 {
            return Err(fail(
                "Exact source exceeds 8192 files, 128 MiB/file or 512 MiB total.",
            ));
        }
    }
    Ok(head)
}
pub(crate) struct Checkout {
    pub root: File,
    pub input_tree: String,
    inputs: Vec<(String, [u8; 32], u32)>,
    _temporary: tempfile::TempDir,
}
impl Checkout {
    pub async fn create(root: &File, commit: &str) -> StudioResult<Self> {
        if inspect(root).await? != commit {
            return Err(fail("The exact source commit changed after review."));
        }
        let temporary = tempfile::Builder::new()
            .prefix("cadre-exact-build-")
            .tempdir()
            .map_err(|e| fail(e.to_string()))?;
        let destination = temporary.path().join("source");
        let path = fs_ops::kernel_path(root).map_err(|e| fail(e.to_string()))?;
        git(
            root,
            &[
                "clone",
                "--quiet",
                "--shared",
                "--no-checkout",
                "--no-hardlinks",
                "--",
                path.to_str()
                    .ok_or_else(|| fail("Invalid repository path."))?,
                destination
                    .to_str()
                    .ok_or_else(|| fail("Invalid checkout path."))?,
            ],
            65536,
        )
        .await?;
        let file = fs_ops::open_dir_nofollow(&destination).map_err(|e| fail(e.to_string()))?;
        git(&file, &["checkout", "--quiet", "--detach", commit], 65536).await?;
        if inspect(&file).await? != commit {
            return Err(fail(
                "The private checkout does not match its quoted commit.",
            ));
        }
        let tree = git(&file, &["rev-parse", &format!("{commit}^{{tree}}")], 128).await?;
        let input_tree = String::from_utf8(tree)
            .map_err(|_| fail("Invalid input tree."))?
            .trim()
            .to_owned();
        let listing = git(&file, &["ls-tree", "-rlz", commit], 2 * 1024 * 1024).await?;
        let mut inputs = Vec::new();
        for row in listing
            .split(|byte| *byte == 0)
            .filter(|row| !row.is_empty())
        {
            let (_, path) = row.split_at(
                row.iter()
                    .position(|byte| *byte == b'\t')
                    .ok_or_else(|| fail("Invalid tracked source path."))?
                    + 1,
            );
            let path = std::str::from_utf8(path)
                .map_err(|_| fail("Exact builds require UTF-8 tracked paths."))?
                .to_owned();
            let (digest, mode) = fingerprint(&file, &path)?;
            inputs.push((path, digest, mode));
        }
        Ok(Self {
            root: file,
            input_tree,
            inputs,
            _temporary: temporary,
        })
    }
    pub async fn verify(&self, commit: &str) -> StudioResult<()> {
        // Generated untracked outputs are allowed. Every tracked source path
        // must still match the exact commit that existed before the build.
        // Native reads intentionally ignore Git's mutable index/stat cache,
        // skip-worktree flags, filters, fsmonitor and local configuration.
        for (path, digest, mode) in &self.inputs {
            if fingerprint(&self.root, path)? != (*digest, *mode) {
                return Err(fail(
                    "The build changed tracked source bytes or executable permissions.",
                ));
            }
        }
        let head = git(&self.root, &["rev-parse", "--verify", "HEAD"], 128).await?;
        if std::str::from_utf8(&head)
            .ok()
            .map(|s| s.trim_end_matches(['\r', '\n']))
            != Some(commit)
        {
            return Err(fail("The build changed its checked-out source commit."));
        }
        Ok(())
    }
}
fn fingerprint(root: &File, path: &str) -> StudioResult<([u8; 32], u32)> {
    let mut directory = fs_ops::clone_dir(root).map_err(|e| fail(e.to_string()))?;
    let mut parts = path.split('/').peekable();
    let mut target_file = None;
    let mut target_meta = None;
    while let Some(part) = parts.next() {
        if part.is_empty() || part == "." || part == ".." {
            return Err(fail("Invalid tracked source component."));
        }
        if parts.peek().is_some() {
            directory = fs_ops::open_dir_at(&directory, part).map_err(|e| fail(e.to_string()))?;
        } else {
            let (file, meta) =
                fs_ops::open_entry_at(&directory, part).map_err(|e| fail(e.to_string()))?;
            target_file = Some(file);
            target_meta = Some(meta);
        }
    }
    let mut file = target_file.ok_or_else(|| fail("Invalid tracked source path."))?;
    let meta = target_meta.ok_or_else(|| fail("Invalid tracked source path."))?;
    if !meta.is_regular || meta.links != 1 || meta.size > 128 * 1024 * 1024 {
        return Err(fail(
            "Tracked inputs must remain bounded regular private files.",
        ));
    }
    #[cfg(unix)]
    let mode = file.metadata().map_err(|e| fail(e.to_string()))?.mode() & 0o111;
    #[cfg(not(unix))]
    let mode = 0u32;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    let mut bytes = 0u64;
    loop {
        let count = file.read(&mut buffer).map_err(|e| fail(e.to_string()))?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        if bytes > 128 * 1024 * 1024 {
            return Err(fail("Tracked source grew beyond its byte budget."));
        }
        hash.update(&buffer[..count]);
    }
    Ok((hash.finalize().into(), mode))
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[tokio::test]
    async fn exact_checkout_freezes_source_and_refuses_changed_tracked_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs_ops::open_dir_nofollow(dir.path()).unwrap();
        git(&root, &["init", "-q"], 65536).await.unwrap();
        git(&root, &["config", "user.name", "Test"], 65536)
            .await
            .unwrap();
        git(
            &root,
            &["config", "user.email", "test@example.invalid"],
            65536,
        )
        .await
        .unwrap();
        fs::write(dir.path().join("source.js"), "original").unwrap();
        git(&root, &["add", "source.js"], 65536).await.unwrap();
        git(&root, &["commit", "-qm", "initial"], 65536)
            .await
            .unwrap();
        let commit = inspect(&root).await.unwrap();
        let checkout = Checkout::create(&root, &commit).await.unwrap();
        fs::write(dir.path().join("source.js"), "changed mutable source").unwrap();
        assert_eq!(
            fs::read_to_string(checkout._temporary.path().join("source/source.js")).unwrap(),
            "original"
        );
        fs::write(
            checkout._temporary.path().join("source/source.js"),
            "original",
        )
        .unwrap();
        checkout.verify(&commit).await.unwrap();
        fs::write(
            checkout._temporary.path().join("source/source.js"),
            "build changed tracked input",
        )
        .unwrap();
        git(
            &checkout.root,
            &["update-index", "--skip-worktree", "source.js"],
            65536,
        )
        .await
        .unwrap();
        assert!(checkout.verify(&commit).await.is_err());
        assert!(Checkout::create(&root, &commit).await.is_err());
    }
    #[tokio::test]
    async fn native_fingerprint_rejects_content_hidden_by_git_stat_cache() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::web_preview::fs_ops::open_dir_nofollow(dir.path()).unwrap();
        git(&root, &["init", "-q"], 65536).await.unwrap();
        git(&root, &["config", "user.name", "Test"], 65536)
            .await
            .unwrap();
        git(
            &root,
            &["config", "user.email", "test@example.invalid"],
            65536,
        )
        .await
        .unwrap();
        fs::write(dir.path().join("source.js"), "original").unwrap();
        git(&root, &["add", "source.js"], 65536).await.unwrap();
        git(&root, &["commit", "-qm", "initial"], 65536)
            .await
            .unwrap();
        let commit = inspect(&root).await.unwrap();
        let checkout = Checkout::create(&root, &commit).await.unwrap();
        let path = checkout._temporary.path().join("source/source.js");
        let old = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        git(
            &checkout.root,
            &["config", "core.trustctime", "false"],
            65536,
        )
        .await
        .unwrap();
        git(&checkout.root, &["update-index", "--refresh"], 65536)
            .await
            .unwrap();
        fs::write(&path, "tampered").unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        assert!(
            git(
                &checkout.root,
                &["diff-index", "--quiet", &commit, "--"],
                65536
            )
            .await
            .is_ok(),
            "fixture must reproduce the stat-cache bypass"
        );
        assert!(
            checkout.verify(&commit).await.is_err(),
            "native hashing must reject the changed bytes"
        );
    }
}
