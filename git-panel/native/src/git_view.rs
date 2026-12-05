//! A session's git info, read — `vcs.summary`, `vcs.diff` and `vcs.remote`.
//!
//! Everything a client needs to render "where is this session working, and what has it touched",
//! answered from the **session's own cwd** and nothing else the caller names except a diff target.
//! The commands' shape and the argument for addressing them by session live in
//! `packages/protocol/src/vcs.ts`; what is here is the reading.
//!
//! # One module, so it can move
//!
//! Every `git` invocation these three commands make is in this file, deliberately rather than
//! tidily. `cadre-vcs` already owns a `GitProvider` behind a `GitRunner` seam, and the honest
//! long-term home for this derivation is there: beside the other git reading, beside its parsers'
//! unit tests, where the TypeScript's counterpart lived. It is here for now because `cadre-vcs` is
//! a *provider* crate — worktrees, merges, detection, operations a project has — and this is a
//! *view* of one session's checkout, which is a different question. When that stops mattering the
//! file moves and `crate::history` keeps its call site.
//!
//! What it must not become is a second place that shells out. Two implementations of "run git and
//! parse it" is how the two come to disagree about a path with a space in it.
//!
//! # Everything runs from the repository root, not the session's cwd
//!
//! The single most important thing this module does, and it is not obvious. **`git status`
//! reports paths relative to the repository root, but `git diff -- <pathspec>` resolves a
//! pathspec relative to the current directory.** A session whose cwd is a subdirectory — which is
//! most of them, and every session in a monorepo — would therefore have `vcs.summary` list
//! `crates/api/src/main.rs` and `vcs.diff` never find it:
//!
//! ```text
//! $ git -C crates status --porcelain=v1 -z          # paths come out root-relative
//!  M crates/api/src/main.rs
//! $ git -C crates diff -- crates/api/src/main.rs    # …and the pathspec is read cwd-relative
//! warning: could not open directory 'crates/crates/': No such file or directory
//! ```
//!
//! So `--show-toplevel` is resolved first and **every** subsequent command runs with `-C <root>`,
//! which makes the two bases the same one. The alternative — translating every path back to a
//! cwd-relative one before it reaches git — needs a correct relative-path implementation for two
//! path dialects, and gets a file that *is* named `..` wrong.
//!
//! # Blocking-free, and bounded
//!
//! Each command carries a [`GIT_TIMEOUT`]. A `git` that hangs — a broken hook, a credential
//! helper, a cwd on a filesystem that has gone away — must not hold a daemon task forever, and a
//! caller is owed an answer either way. The work is async rather than `spawn_blocking` because
//! that is what `GitRunner::run` already is: a tokio process, awaited. What is left on this thread
//! is parsing, over a string.
//!
//! # A panic is answered, never dropped
//!
//! Same discipline as `crate::history`: silence on this surface is indistinguishable from a daemon
//! that predates the command, and the client reads it as the machine being unreachable. A
//! panicking read therefore comes back as an `error`-carrying reply.
//!
//! # Untrusted input
//!
//! `vcs.diff`'s `target` is the one field a caller supplies that reaches a process, so it is
//! validated *before* anything is spawned: a leading `-` is refused outright, because git reads
//! one as an option wherever the argument sits (`--upload-pack=…` is a program to run); a sha must
//! be 7..40 hex characters; and a path may not carry a NUL or a newline, nor climb out of the
//! checkout with `..`. Paths additionally go after `--`, but the validation is what closes revision
//! syntax, which `--` does not. See [`parse_target`], and the hostile cases at the foot of this
//! file — they are the reason the guard is on the input rather than on the outcome.

use std::path::Path;
use std::time::Duration;

use cadre_protocol::generated::{
    ClientCommand, VcsChange, VcsChangeStatus, VcsCommit, VcsDiffCmd, VcsDiffFile, VcsDiffResult,
    VcsRemoteCmd, VcsRemoteResult, VcsRemoteResultGithub, VcsRemoteResultIssuesItem,
    VcsRemoteResultPrsItem, VcsRepoSummary, VcsSummaryCmd, VcsSummaryResult,
};
use cadre_vcs::path::paths_equal;
use cadre_vcs::repo_root::{linked_worktree_main_root, main_checkout_root};
use cadre_vcs::run::{GitRunner, RealGitRunner, RunResult};

/* ------------------------------------------------------------------ *
 * Bounds
 * ------------------------------------------------------------------ */

/// Commits listed for one session's repository, newest first.
pub const VCS_COMMIT_LIMIT: usize = 20;
/// The most of a session's own commits one summary carries, newest first.
pub const VCS_SESSION_COMMIT_LIMIT: usize = 50;
/// Uncommitted changes listed for one session's repository.
pub const VCS_CHANGE_LIMIT: usize = 50;
/// Files one diff reply may carry.
pub const VCS_DIFF_FILE_LIMIT: usize = 50;
/// Total **patch** bytes one diff reply may carry when the caller names no budget.
///
/// The desktop client's number. `vcs.diff` also serves the plugin bridge, whose result bound is
/// 64 KiB and a hard refusal rather than a chunk, so a caller may name a smaller one — see
/// `VCS_DIFF_MAX_BYTES_MAX` in `packages/protocol/src/vcs.ts`. This is the ceiling, not the only
/// answer.
///
/// **Patch bytes, and only patch bytes.** The reply's own fields — the echoed `target`, the ids,
/// every file's path and a rename's old path, and on a failure the whole of git's diagnostic output
/// — are outside this budget, so a reply can exceed it without a single patch being cut. Bounding
/// the *serialised* reply is the frame bridge's job (`PLUGIN_BRIDGE_MAX_PAYLOAD_BYTES`, a hard
/// refusal) and not something this number can promise; a caller that needs the whole reply to fit
/// has to size for the metadata too, which is why the bridge figure is a heuristic.
pub const VCS_DIFF_PATCH_LIMIT: usize = 512 * 1024;
/// How long one `git` may take before it is abandoned.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(5);
/// The whole `gh` path's budget: a network call whose result is decoration must not be able to make
/// the card slow. Applied as one deadline over both `gh` calls, not per call.
pub const GH_TIMEOUT: Duration = Duration::from_secs(5);
/// `gh auth status` on its own — it reads a config file, so anything slower than this is a hang.
pub const GH_AUTH_TIMEOUT: Duration = Duration::from_secs(3);

/// The separator between fields of one `git log` record.
///
/// **NUL**, which is the one byte a git identity *cannot* hold — git rejects a `user.name`
/// containing one — and that is why the format frames on it rather than on a rarer-looking control
/// character. The obvious choice is `\x1f`, "the unit separator, which nobody types", and it is
/// wrong: git accepts that byte in a `user.name`, so an author named with one splits the field it
/// sits in and corrupts the field next to it. That was written, reviewed, reproduced against a real
/// git, and replaced. (Raised by an independent review.)
///
/// Records are separated by **newlines** instead — `%x0a` — since the NUL now carries the fields. A
/// newline cannot appear in a record either: `%s` is one line by construction (git replaces newlines
/// in a subject with spaces), and the same validation that refuses a NUL in an identity refuses a
/// newline. [`parse_log`] reads five NUL-separated fields per newline-separated record.
const FIELD_SEP: char = '\u{0}';

/* ------------------------------------------------------------------ *
 * The view
 * ------------------------------------------------------------------ */

/// Reads git state for one session's checkout.
///
/// Holds a runner rather than a `GitProvider` because it needs exactly one method of it, and
/// because that seam is what lets the tests drive output a real `git` cannot be made to produce on
/// demand. [`Default`] is [`RealGitRunner`], which is what the daemon builds.
#[derive(Clone, Debug)]
pub struct GitView {
    runner: std::sync::Arc<dyn GitRunner>,
    /// The `gh` program `vcs.remote` asks the forge through. `"gh"` — found on `PATH` — everywhere
    /// but a test, which points it at a program that does not exist to pin the "`gh` is absent"
    /// answer on a real repository without touching the process environment (`set_var` is racy
    /// across a `#[tokio::test]`'s threads, and this crate does not call it).
    gh: std::ffi::OsString,
}

impl Default for GitView {
    fn default() -> Self {
        Self::new()
    }
}

impl GitView {
    /// A view that runs the real `git`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            runner: std::sync::Arc::new(RealGitRunner),
            gh: "gh".into(),
        }
    }

    /// A view driven by a supplied runner — the seam the tests use.
    #[must_use]
    pub fn with_runner(runner: std::sync::Arc<dyn GitRunner>) -> Self {
        Self {
            runner,
            gh: "gh".into(),
        }
    }

    /// This view, asking the forge through `program` instead of `gh` on `PATH`. Tests only.
    #[cfg(test)]
    #[must_use]
    pub fn with_gh(mut self, program: impl Into<std::ffi::OsString>) -> Self {
        self.gh = program.into();
        self
    }

    /// `vcs.summary` for the session whose cwd is `cwd`.
    ///
    /// `cwd` comes from the daemon's own roster, never from the client.
    pub async fn summary(&self, cmd: &VcsSummaryCmd, cwd: Option<String>) -> VcsSummaryResult {
        self.summary_for_session(cmd, cwd, None).await
    }

    /// [`Self::summary`], with what the session's transcript says about the commits it made.
    ///
    /// `evidence` is `None` when the transcript could not be read; the reply then carries no
    /// `sessionCommits` at all, which a client reads as "unknown" rather than "none".
    pub async fn summary_for_session(
        &self,
        cmd: &VcsSummaryCmd,
        cwd: Option<String>,
        evidence: Option<crate::session_commits::SessionEvidence>,
    ) -> VcsSummaryResult {
        // **A session this daemon does not know is an error; a directory that is not a repository
        // is not.** Both arrive here as "no cwd", and they are different facts: the first is a
        // caller asking about the wrong machine, the second is a session sitting in `/tmp`, which
        // `notRepo` describes as a healthy answer.
        let Some(cwd) = cwd else {
            return summary_failed(cmd, "no session with that id on this machine");
        };
        let answer = match self.summary_read(&cwd, evidence.as_ref()).await {
            Ok(SummaryRead::Repo(repo)) => VcsSummaryResult {
                error: None,
                not_repo: None,
                repo: Some(*repo),
                ..summary_reply(cmd)
            },
            Ok(SummaryRead::NotRepo) => VcsSummaryResult {
                error: None,
                not_repo: Some(true),
                repo: None,
                ..summary_reply(cmd)
            },
            Err(Failed(reason)) => summary_failed(cmd, &reason),
        };
        answer
    }

    /// `vcs.diff` for the session whose cwd is `cwd`.
    pub async fn diff(&self, cmd: &VcsDiffCmd, cwd: Option<String>) -> VcsDiffResult {
        let Some(cwd) = cwd else {
            return diff_failed(cmd, "no session with that id on this machine");
        };
        // **Validated before anything runs.** The guard belongs on the input because the point of
        // refusing an option-shaped target is that the process is never created.
        let target = match parse_target(&cmd.target) {
            Ok(target) => target,
            Err(reason) => return diff_failed(cmd, &reason),
        };
        // **Clamped at both ends here, and the upper end is not belt-and-braces.** The Zod schema
        // bounds this field to `VCS_DIFF_MAX_BYTES_MAX`, but that schema is the *client's* copy:
        // the daemon decodes into the generated Rust types, whose `Option<i64>` carries no range,
        // so a caller that sends `maxBytes: 9e18` reaches this line unclamped. Without the upper
        // bound that is a reply of arbitrary size assembled and pushed across the relay — a
        // self-inflicted denial of service from one field.
        //
        // The lower bound is the other half: `0` or a negative would cast to a huge `usize` (or cut
        // every patch to nothing), and neither is a budget any caller can mean.
        //
        // **What this bounds, exactly.** The cap is applied to the *reply*, after `git` has run and
        // its output is already in memory: `GitRunner::run` collects complete stdout, and
        // `diff_commit` assembles up to `VCS_DIFF_FILE_LIMIT` whole patches before `cap_patch` sees
        // them. So this is a bound on what crosses the wire, not on what the daemon allocates — a
        // `maxBytes: 1` still reads the whole file. Bounding the read needs a bounded
        // process-output collector in `cadre-vcs::run`, which is a larger change than this one and
        // is not made here. Saying so is the point: a reply budget presented as a memory bound
        // would be wrong in the direction that matters when it is trusted.
        let budget = cmd
            .max_bytes
            .unwrap_or(VCS_DIFF_PATCH_LIMIT as i64)
            .clamp(1, VCS_DIFF_PATCH_LIMIT as i64) as usize;
        // Optional on the wire, and **absent means zero** — the first page, which is what an older
        // caller and an older daemon both mean by sending nothing.
        let offset = cmd.file_offset.unwrap_or(0).max(0) as usize;
        let (files, truncated, omitted, total) =
            match self.diff_read(&cwd, &target, budget, offset).await {
                Ok(read) => read,
                Err(Failed(reason)) => return diff_failed(cmd, &reason),
            };
        VcsDiffResult {
            error: None,
            files,
            // `Some` only when bytes actually cut something, so a caller reads "nothing was lost by
            // the budget" as an absence rather than as a zero to compare against.
            patch_truncated_files: (omitted > 0).then_some(omitted as i64),
            request_id: cmd.request_id.clone(),
            session_id: cmd.session_id.clone(),
            target: cmd.target.clone(),
            total_files: Some(total as i64),
            truncated: truncated.then_some(true),
            r#type: VcsDiffResult::TYPE.to_owned(),
        }
    }

    /// `vcs.remote` for the session whose cwd is `cwd`.
    pub async fn remote(&self, cmd: &VcsRemoteCmd, cwd: Option<String>) -> VcsRemoteResult {
        let Some(cwd) = cwd else {
            return remote_failed(cmd, "no session with that id on this machine");
        };
        let read = match self.remote_read(&cwd).await {
            Ok(read) => read,
            Err(Failed(reason)) => return remote_failed(cmd, &reason),
        };
        VcsRemoteResult {
            error: None,
            github: read.github,
            issues: read.issues,
            issues_unavailable: read.issues_unavailable,
            prs: read.prs,
            referenced_numbers: read.referenced_numbers,
            remote_url: read.remote_url,
            request_id: cmd.request_id.clone(),
            session_id: cmd.session_id.clone(),
            unavailable: read.unavailable,
            r#type: VcsRemoteResult::TYPE.to_owned(),
        }
    }

    /* -------------------------------------------------------------- *
     * Running git
     * -------------------------------------------------------------- */

    /// One `git -C <cwd>` run, with [`GIT_TIMEOUT`] applied.
    ///
    /// `Err` is "could not run at all" — a spawn failure or a timeout, both of which a caller can
    /// only report. A `git` that ran and exited non-zero is `Ok`, exactly the split [`GitRunner`]
    /// itself makes, and it is the caller's to read.
    async fn git(&self, cwd: &Path, args: &[&str]) -> Result<RunResult, Failed> {
        match tokio::time::timeout(GIT_TIMEOUT, self.runner.run(cwd, args)).await {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(err)) => Err(Failed(format!("could not run git: {err}"))),
            Err(_) => Err(Failed(format!(
                "git did not answer within {} seconds",
                GIT_TIMEOUT.as_secs()
            ))),
        }
    }

    /// A `git` run that must exit zero; a failure reaches the caller as `error`.
    ///
    /// Distinct from [`Self::git`] because only some calls here have a "it failed, and that is the
    /// answer" reading — the upstream lookup, and the untracked-file probe. Everywhere else a
    /// failed `git` means the summary cannot be built, and answering half of one would be worse
    /// than answering an error: a card reading "clean" because `git status` crashed is a lie about
    /// the user's work.
    async fn checked(&self, cwd: &Path, args: &[&str]) -> Result<String, Failed> {
        let result = self.git(cwd, args).await?;
        if result.succeeded() {
            return Ok(result.stdout);
        }
        Err(Failed(describe(&result)))
    }

    /// Whether `HEAD` names a branch that has no commit yet — a fresh `git init`.
    ///
    /// Asked structurally rather than by reading a failure message: `rev-parse --verify HEAD` fails
    /// on an unborn `HEAD` and succeeds on every other, while `symbolic-ref` succeeds on an unborn
    /// one. Both together say "a branch is checked out and it points at nothing", which no other
    /// state produces. A message match would be the translated-prose trap `cadre_vcs::run`
    /// records at length.
    async fn head_is_unborn(&self, root: &Path) -> Result<bool, Failed> {
        // `--verify --quiet` exits 1 for an unresolved rev, which is the "no" this asks about;
        // a git that could not be run is not that answer and must not be read as one.
        let resolves = self
            .tolerant(root, &["rev-parse", "--verify", "--quiet", "HEAD"])
            .await?
            .is_some();
        let symbolic = self
            .tolerant(root, &["symbolic-ref", "--quiet", "HEAD"])
            .await?
            .is_some();
        Ok(symbolic && !resolves)
    }

    /// The same run, tolerating a non-zero exit, for the commands whose failure is an answer.
    ///
    /// **`Ok(None)` is "git ran and said no"; `Err` is "git could not be asked".** The distinction is
    /// the whole reason this is not the `Option` it started as (#1063, raised by an independent
    /// review). A spawn failure or a timeout is not an answer to any question this module asks, and
    /// folding it into `None` let a timed-out `git status` read as "a clean working tree" and a
    /// timed-out `git diff` read as "this file did not change" - a silent lie, in a reader that has
    /// no other way to tell. Every caller now either propagates the `Err` or names, in one word at
    /// the call site, that absence *is* the answer it wants.
    ///
    /// **The line terminator is stripped here**, so a caller comparing the answer to a literal is
    /// comparing to what git *said* rather than to what git said plus a newline. `rev-parse
    /// --abbrev-ref HEAD` answers `HEAD\n` on a detached checkout, and the comparison that decides
    /// "not on a branch" is against the bare word — which a `Some("HEAD\n")` silently never matches,
    /// turning a detached checkout into a branch named `HEAD`. (Found by this module's own detached
    /// test going red after the `Option` became a `Result`.)
    async fn tolerant(&self, cwd: &Path, args: &[&str]) -> Result<Option<String>, Failed> {
        match self.git(cwd, args).await {
            Ok(result) if result.succeeded() => {
                Ok(Some(strip_terminator(&result.stdout).to_owned()))
            }
            Ok(_) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /* -------------------------------------------------------------- *
     * The reads
     * -------------------------------------------------------------- */

    /// The whole `vcs.summary` read.
    async fn summary_read(
        &self,
        cwd: &str,
        evidence: Option<&crate::session_commits::SessionEvidence>,
    ) -> Result<SummaryRead, Failed> {
        let dir = Path::new(cwd);
        // Asked first, because everything below assumes a repository. A **directory that does not
        // exist answers `notRepo` here too**, and that is deliberate: a checkout that was deleted is
        // not a repository either, and a client cannot do anything with it beyond not drawing the
        // card.
        //
        // **A `git` that could not be run is not that answer.** `Err` from [`Self::git`] is a spawn
        // failure or a timeout — the machine could not ask, which says nothing about whether the
        // directory is a repository, and reporting `notRepo` for it would tell a client that a
        // session's checkout is not under version control when the truth is that the daemon could
        // not look. `git` exiting non-zero *is* the answer: that is what "not inside a work tree"
        // looks like. (Raised by an independent review, and pinned by the test the review's sibling
        // session added.)
        // Combine `--is-inside-work-tree` and `--show-toplevel` into one subprocess: on a non-repo
        // or bare repo git exits non-zero (NotRepo); on a work tree stdout starts with `"true\n"`
        // followed by the toplevel path (preserving any embedded newlines in POSIX paths).
        let root_raw = match self
            .git(
                dir,
                &["rev-parse", "--is-inside-work-tree", "--show-toplevel"],
            )
            .await
        {
            Ok(result) if result.succeeded() => {
                let Some(rest) = result
                    .stdout
                    .strip_prefix("true\r\n")
                    .or_else(|| result.stdout.strip_prefix("true\n"))
                else {
                    return Ok(SummaryRead::NotRepo);
                };
                let toplevel = strip_terminator(rest);
                if toplevel.is_empty() {
                    cwd.to_owned()
                } else {
                    toplevel.to_owned()
                }
            }
            Ok(_) => return Ok(SummaryRead::NotRepo),
            Err(err) => return Err(err),
        };
        // Normalize to platform path separators: git uses `/` even on Windows, but `mainRoot`
        // comes through `Path::display` with `\`. Make them agree (#1189).
        let native = native_spelling(&root_raw);
        let root = native.as_str();
        let at_root = Path::new(root);

        // The main checkout, from git's own `.git`/`commondir` records rather than by running git
        // again — the same function the session roster uses for `Summary.repoRoot` (#914), reused so
        // the two cannot disagree about which repository a worktree belongs to. The fallback covers
        // the layouts that function deliberately declines (a worktree of a *bare* repository, a
        // submodule): there the checkout is its own repository, which is what `repoName` then says.
        let root_path = Path::new(root);
        let main = linked_worktree_main_root(root_path).or_else(|| main_checkout_root(root_path));
        let (is_worktree, main_root) = match &main {
            Some(main) if !paths_equal(main, root_path) => (true, Some(main.display().to_string())),
            _ => (false, None),
        };
        let repo_name = main
            .as_deref()
            .unwrap_or(root_path)
            .file_name()
            .map_or_else(
                || root.to_owned(),
                |name| name.to_string_lossy().into_owned(),
            );

        // Branch, and the detached case. The wire spells "not on a branch" as `""` plus the sha, so
        // a client that renders `branch` alone does not print the word HEAD as though it were one.
        //
        // **`symbolic-ref`, not `rev-parse --abbrev-ref HEAD`**, because the latter fails on an
        // *unborn* `HEAD` — a fresh `git init` with nothing committed, a state a session is really
        // in — exiting 128 with "ambiguous argument 'HEAD'" and taking the whole summary down with
        // it. `symbolic-ref` reads the ref `HEAD` points at without resolving it to a commit, so it
        // names the branch whether or not the branch has one, and it fails (128, "not a symbolic
        // ref") in exactly one case: a detached `HEAD`, which is what that failure then means.
        // Measured against a real git before this was written; the unborn case is pinned below.
        // A non-zero exit here has exactly one meaning - a detached `HEAD` - so absence is the
        // answer. A git that could not be run at all is not, and propagates.
        // Run symbolic-ref and upstream lookup concurrently — they are independent git reads.
        let (symbolic_res, upstream_res) = tokio::join!(
            self.tolerant(at_root, &["symbolic-ref", "--quiet", "--short", "HEAD"]),
            self.tolerant(
                at_root,
                &[
                    "rev-parse",
                    "--abbrev-ref",
                    "--symbolic-full-name",
                    "@{upstream}",
                ],
            )
        );
        let symbolic = symbolic_res?
            .map(|out| strip_terminator(&out).to_owned())
            .filter(|name| !name.is_empty());
        let (branch, detached_sha) = if let Some(branch) = symbolic {
            (branch, None)
        } else {
            let sha = self
                .tolerant(at_root, &["rev-parse", "--short", "HEAD"])
                .await?
                .unwrap_or_default();
            let sha = sha.trim();
            (
                String::new(),
                Some(if sha.is_empty() {
                    "HEAD".to_owned()
                } else {
                    sha.to_owned()
                }),
            )
        };

        // Upstream, and divergence. A branch with no upstream is the common case for a session's
        // own branch, and is **not** an error: the `rev-parse` fails, and that failure is the
        // answer.
        let upstream = upstream_res?
            .map(|out| out.trim().to_owned())
            .filter(|value| !value.is_empty());
        // `rev-list --left-right --count A...HEAD` prints "<left>\t<right>". The left side is what
        // is reachable from `A` alone — the commits this branch is *missing* — so it is `behind`.
        // Measured rather than assumed: the order is the one thing about this command that is easy
        // to get backwards, and getting it backwards swaps the two numbers silently.
        let (ahead, behind) = match &upstream {
            None => (None, None),
            Some(upstream) => {
                // Absence means the count could not be read (a shallow clone, a deleted upstream);
                // a git that could not be run is not that, and propagates.
                let counts = self
                    .tolerant(
                        at_root,
                        &[
                            "rev-list",
                            "--left-right",
                            "--count",
                            &format!("{upstream}...HEAD"),
                        ],
                    )
                    .await?
                    .and_then(|line| parse_counts(&line));
                match counts {
                    Some((behind, ahead)) => (Some(ahead), Some(behind)),
                    None => (None, None),
                }
            }
        };

        // Let both runners finish even if one fails, so each reaps its own child process.
        let (commits_result, changes_result, comparison_refs) = tokio::join!(
            self.commits(at_root),
            self.changes(at_root),
            self.comparison_refs(at_root)
        );
        let comparison_base = comparison_refs
            .as_ref()
            .and_then(|refs| {
                refs.iter()
                    .find(|r| r.as_str() == "refs/remotes/origin/HEAD")
                    .or_else(|| refs.iter().find(|r| r.as_str() == "refs/heads/main"))
                    .or_else(|| refs.iter().find(|r| r.as_str() == "refs/heads/master"))
            })
            .cloned();
        let (commits, commits_truncated) = commits_result?;
        let (changes, changes_truncated) = changes_result?;
        // A bounded transcript read or an unresolved commit leaves the answer partial.
        let (session_commits, searched_all) = match evidence {
            None => (None, false),
            Some(evidence) => {
                let (commits, resolved_all) = self.session_commits(at_root, &evidence.shas).await;
                (Some(commits), evidence.complete && resolved_all)
            }
        };

        Ok(SummaryRead::Repo(Box::new(VcsRepoSummary {
            session_commits,
            session_commits_complete: evidence.map(|_| searched_all),
            ahead,
            behind,
            branch,
            comparison_refs,
            comparison_base,
            changes,
            changes_truncated: changes_truncated.then_some(true),
            commits,
            commits_truncated: commits_truncated.then_some(true),
            detached_sha,
            is_worktree,
            main_root,
            repo_name,
            root: root.to_owned(),
            upstream,
        })))
    }

    async fn comparison_refs(&self, root: &Path) -> Option<Vec<String>> {
        let out = self
            .checked(
                root,
                &[
                    "for-each-ref",
                    "--count=300",
                    "--sort=-committerdate",
                    "--format=%(refname)",
                    "refs/heads",
                    "refs/remotes",
                ],
            )
            .await
            .ok()?;
        Some(
            out.lines()
                .filter(|name| valid_comparison_ref(name))
                .map(str::to_owned)
                .collect(),
        )
    }

    /// The newest [`VCS_COMMIT_LIMIT`] commits, newest first, and whether the cap cut rows.
    ///
    /// `-z` between records and `\x1f` between fields, as the constants describe. The parsing is
    /// [`parse_log`]'s, and it is careful about the one field that can contain the separator it is
    /// split on.
    async fn commits(&self, root: &Path) -> Result<(Vec<VcsCommit>, bool), Failed> {
        // One more than the cap, so "there were more" is a fact rather than a guess.
        let limit = format!("--max-count={}", VCS_COMMIT_LIMIT + 1);
        // `%x1f` is deliberately *not* the separator; see [`FIELD_SEP`]. `-z` terminates each
        // record with a NUL of its own, so the format carries NULs only *between* fields and the
        // stream splits into whole records first.
        let result = self
            .git(
                root,
                &["log", "-z", &limit, "--format=%H%x00%h%x00%s%x00%an%x00%cI"],
            )
            .await?;
        if !result.succeeded() {
            // **An unborn `HEAD` has no log, and that is an answer.** A fresh `git init` makes
            // `git log` exit 128 with "your current branch 'main' does not have any commits yet";
            // the honest summary of that repository is *zero commits*, not a failed read. Only that
            // one state is excused — asked of git directly rather than matched out of the message,
            // which is prose and translated — and every other failure is still an error.
            if self.head_is_unborn(root).await? {
                return Ok((Vec::new(), false));
            }
            return Err(Failed(describe(&result)));
        }
        Ok(parse_log(&result.stdout))
    }

    /// Resolve evidence in the checkout's shared object store, including sibling worktrees.
    async fn session_commits(&self, root: &Path, shas: &[String]) -> (Vec<VcsCommit>, bool) {
        let mut commits = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut complete = true;
        for batch in shas.rchunks(8) {
            let mut pending = Vec::with_capacity(batch.len());
            for sha in batch.iter().rev() {
                pending.push(self.resolve_commit(root, sha));
            }
            for commit in futures::future::join_all(pending).await {
                let Some(commit) = commit else {
                    complete = false;
                    continue;
                };
                if seen.insert(commit.sha.clone()) {
                    if commits.len() == VCS_SESSION_COMMIT_LIMIT {
                        return (commits, false);
                    }
                    commits.push(commit);
                }
            }
        }
        (commits, complete)
    }

    async fn resolve_commit(&self, root: &Path, sha: &str) -> Option<VcsCommit> {
        let sha = validate_sha(sha).ok()?;
        let query = format!("--disambiguate={sha}");
        let result = self.git(root, &["rev-parse", &query]).await.ok()?;
        let mut objects = result.stdout.lines();
        let oid = objects.next()?;
        if !result.succeeded()
            || objects.next().is_some()
            || oid.len() != 40
            || !oid.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        let result = self
            .git(
                root,
                &[
                    "log",
                    "--no-walk",
                    "-z",
                    "--format=%H%x00%h%x00%s%x00%an%x00%cI",
                    oid,
                    "--",
                ],
            )
            .await
            .ok()?;
        // A tag can peel to a commit, but is not the object Git reported creating.
        if !result.succeeded() {
            return None;
        }
        parse_log_records(&result.stdout)
            .into_iter()
            .find(|commit| commit.sha == oid)
    }

    /// Uncommitted changes: `git status` for the list, numstat for the counts.
    ///
    /// Three commands rather than one, because there is no single one that answers both: status
    /// knows which files and in what state, numstat knows how many lines, and only the latter has
    /// the `-`-means-binary convention.
    async fn changes(&self, root: &Path) -> Result<(Vec<VcsChange>, bool), Failed> {
        // Run `git status` and `git diff HEAD --numstat -z --` concurrently: on every normal
        // (non-unborn) repo this eliminates two serial subprocesses (`head_is_unborn` + waiting
        // for `status` before launching `diff`). The `--` separator ensures git always parses
        // `HEAD` as a revision rather than a pathspec even on an unborn repo with a file named
        // `HEAD`, so unborn repos always fall through to the empty-tree fallback.
        let (status_res, diff_head_res) = tokio::join!(
            self.checked(root, &["status", "--porcelain=v1", "-z"]),
            self.tolerant(root, &["diff", "HEAD", "--numstat", "-z", "--"]),
        );
        let status = status_res?;
        let entries = parse_status_z(&status);

        let numbers = match diff_head_res? {
            Some(out) => parse_numstat_z(&out),
            None => {
                if self.head_is_unborn(root).await? {
                    let empty = self.empty_tree(root).await?;
                    let out = self
                        .tolerant(root, &["diff", &empty, "--numstat", "-z", "--"])
                        .await?
                        .ok_or_else(|| {
                            Failed("could not read this repository's changes".to_owned())
                        })?;
                    parse_numstat_z(&out)
                } else {
                    return Err(Failed(
                        "could not read this repository's changes".to_owned(),
                    ));
                }
            }
        };

        let truncated = entries.len() > VCS_CHANGE_LIMIT;
        let changes = entries
            .iter()
            .take(VCS_CHANGE_LIMIT)
            .map(|entry| {
                // **Both names, for a rename.** `git diff` reports a rename under the pair — and in
                // one case under the *source* alone (a rename staged and then deleted in the working
                // tree prints `0 1 old.txt`), so a lookup by the destination finds no row and would
                // report a confident zero. Asking for both names is what makes the row findable.
                // (Raised by a second review.)
                let counts = counts_for(&numbers, &[], &entry.path).or_else(|| {
                    entry
                        .original
                        .as_deref()
                        .and_then(|old| counts_for(&numbers, &[], old))
                });
                // A tracked file with **no row anywhere** is one whose content matches `HEAD` —
                // staged one way and reverted the other, say — and its honest count is zero, not
                // "no number". Absent stays reserved for what the field documents: an untracked
                // file, which has no diff at all, and a binary one, which numstat marks with `-`.
                let counts = counts.or((entry.status != VcsChangeStatus::Untracked).then_some(
                    Counts {
                        added: Some(0),
                        removed: Some(0),
                        binary: false,
                    },
                ));
                VcsChange {
                    added: counts.and_then(|counts| counts.added),
                    binary: counts.is_some_and(Counts::binary).then_some(true),
                    old_path: entry.original.clone(),
                    path: entry.path.clone(),
                    removed: counts.and_then(|counts| counts.removed),
                    status: entry.status,
                }
            })
            .collect();
        Ok((changes, truncated))
    }

    /// The empty tree's object name, for comparing an unborn `HEAD` against nothing.
    ///
    /// `git hash-object -t tree /dev/null` is git's own way of naming the empty tree and produces
    /// the same constant every time; the constant is not hard-coded because a repository with a
    /// different hash algorithm would produce a different one.
    async fn empty_tree(&self, root: &Path) -> Result<String, Failed> {
        let out = self
            .checked(root, &["hash-object", "-t", "tree", "/dev/null"])
            .await?;
        let out = strip_terminator(&out).to_owned();
        if out.is_empty() {
            return Err(Failed("could not name the empty tree".to_owned()));
        }
        Ok(out)
    }

    /// The whole `vcs.diff` read.
    async fn diff_read(
        &self,
        cwd: &str,
        target: &Target,
        budget: usize,
        offset: usize,
    ) -> Result<(Vec<VcsDiffFile>, bool, usize, usize), Failed> {
        let dir = Path::new(cwd);
        // The same root resolution the summary makes, and for the same reason: the paths in a
        // status record and the pathspecs the diff calls take are in different bases unless both
        // are the root. `notRepo` cannot happen for a target that got this far in practice — the
        // client only asks about a file a summary showed it — so a directory that is not a
        // repository is reported as a failure here rather than as a third answer.
        let root = self.checked(dir, &["rev-parse", "--show-toplevel"]).await?;
        let root = strip_terminator(&root);
        let root = if root.is_empty() { cwd } else { root };
        // Normalize to platform separators, as `vcs.summary` does (#1189).
        let root = native_spelling(root);
        let at_root = Path::new(&root);
        match target {
            Target::Worktree(path) => self.diff_worktree(at_root, path, budget).await,
            Target::Commit(sha) => self.diff_commit(at_root, sha, budget, offset).await,
            Target::Checkout(mode) => {
                let base = if *mode == CheckoutDiff::All && self.head_is_unborn(at_root).await? {
                    self.empty_tree(at_root).await?
                } else {
                    "HEAD".to_owned()
                };
                let revisions = match mode {
                    CheckoutDiff::All => vec![base.as_str()],
                    CheckoutDiff::Staged => vec!["--cached"],
                    CheckoutDiff::Unstaged => vec![],
                };
                self.diff_range(
                    at_root,
                    &revisions,
                    *mode != CheckoutDiff::Staged,
                    budget,
                    offset,
                )
                .await
            }
            Target::Branch(base, head) => {
                let base = self.comparison_oid(at_root, base).await?;
                let head = self.comparison_oid(at_root, head).await?;
                let range = format!("{base}...{head}");
                self.diff_range(at_root, &[&range], false, budget, offset)
                    .await
            }
        }
    }

    async fn comparison_oid(&self, root: &Path, name: &str) -> Result<String, Failed> {
        let commit = format!("{name}^{{commit}}");
        let oid = self
            .checked(
                root,
                &["rev-parse", "--verify", "--end-of-options", &commit],
            )
            .await?;
        validate_sha(oid.trim()).map_err(Failed)
    }

    async fn diff_range(
        &self,
        root: &Path,
        revisions: &[&str],
        include_untracked: bool,
        budget: usize,
        offset: usize,
    ) -> Result<(Vec<VcsDiffFile>, bool, usize, usize), Failed> {
        let args = |format| {
            let mut args = vec![
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--find-renames",
                format,
                "-z",
            ];
            args.extend_from_slice(revisions);
            args.push("--");
            args
        };
        let (listing, counts) = tokio::try_join!(
            async { self.checked(root, &args("--name-status")).await },
            async { self.checked(root, &args("--numstat")).await },
        )?;
        let mut files = parse_name_status_z(&listing);
        let counts = parse_numstat_z(&counts);
        let mut mixed_paths = false;
        if include_untracked {
            let untracked = self
                .checked(root, &["ls-files", "--others", "--exclude-standard", "-z"])
                .await?;
            // After `git rm --cached`, a path can be both a tracked deletion and an untracked
            // file. Keep one row per path and disclose that this view omits the untracked half.
            let tracked: std::collections::HashSet<_> =
                files.iter().map(|(path, _, _)| path.as_str()).collect();
            let additions = untracked
                .split_terminator('\0')
                .filter(|name| !name.is_empty())
                .filter_map(|name| {
                    if tracked.contains(name) {
                        mixed_paths = true;
                        None
                    } else {
                        Some((name.to_owned(), VcsChangeStatus::Untracked, None))
                    }
                })
                .collect::<Vec<_>>();
            files.extend(additions);
        }
        let total = files.len();
        let mut left = budget;
        let mut omitted = 0;
        let mut result = Vec::new();
        for (path, status, old_path) in files.into_iter().skip(offset).take(VCS_DIFF_FILE_LIMIT) {
            let untracked = status == VcsChangeStatus::Untracked;
            let readable =
                !untracked || validate_path(&path).is_ok() && path_is_inside(root, &path);
            let counts = if untracked && readable && left > 0 {
                self.untracked_probe(root, &path).await
            } else {
                counts_for(&counts, &[], &path)
            };
            let binary = counts.is_some_and(Counts::binary);
            let patch = if binary {
                String::new()
            } else if left == 0 || !readable {
                omitted += 1;
                String::new()
            } else if untracked {
                self.untracked_patch(root, &path).await.unwrap_or_default()
            } else {
                let literal = literal_pathspec(&path);
                let old = old_path.as_deref().map(literal_pathspec);
                let mut args = args("--patch");
                args.push(&literal);
                if let Some(old) = &old {
                    args.push(old);
                }
                self.checked(root, &args).await?
            };
            let file = VcsDiffFile {
                added: counts.and_then(|counts| counts.added),
                removed: counts.and_then(|counts| counts.removed),
                binary: binary.then_some(true),
                old_path,
                patch,
                path,
                status,
            };
            let (mut bounded, _, cut) = cap_patch(vec![file], left);
            let file = bounded.pop().expect("one file");
            omitted += cut;
            left -= file.patch.len();
            result.push(file);
        }
        let truncated = mixed_paths || offset.saturating_add(result.len()) < total || omitted > 0;
        Ok((result, truncated, omitted, total))
    }

    /// One file's uncommitted changes.
    ///
    /// Three sources, because "this file's current diff" has three: `git diff` for the unstaged
    /// half, `git diff --cached` for the staged half, and — for a file git has never seen — the
    /// file's own content rendered as an all-additions patch. An untracked file has no diff at all
    /// until it is added, and a client that showed nothing for one would show nothing for the most
    /// common kind of new file a session writes.
    async fn diff_worktree(
        &self,
        root: &Path,
        path: &str,
        budget: usize,
    ) -> Result<(Vec<VcsDiffFile>, bool, usize, usize), Failed> {
        // This path's status, and a rename's other half, from the same parser the summary uses.
        // **Unrestricted, then filtered here.** A pathspec-limited `git status` does not report a
        // rename's *pair* — asked about the new name alone it answers `A  new.txt` with no source,
        // measured — so a rename's `oldPath` would be silently lost and the patch below would fall
        // back to the new name only, which is the defect this whole block exists to avoid. The
        // rename pairing is done by the status walk itself and cannot be asked for a subset.
        let status = self
            .tolerant(root, &["status", "--porcelain=v1", "-z"])
            .await?
            .unwrap_or_default();
        // Before anything runs: a path that resolves outside the checkout names a file this
        // session does not own. See [`path_is_inside`].
        if !path_is_inside(root, path) {
            return Err(Failed(
                "that path resolves outside the session's checkout".to_owned(),
            ));
        }
        let literal = literal_pathspec(path);
        let entries = parse_status_z(&status);
        // Exact first. Failing that, the *collapsed* form of an untracked directory: git's default
        // `--untracked-files=normal` lists `?? sub/` and says nothing about the files under it, so a
        // path inside one has no row of its own — and it is untracked all the same. Matching the
        // prefix here is what makes the inside of a new folder behave like the new file it is.
        let entry = entries
            .iter()
            .find(|entry| entry.path == path)
            .or_else(|| {
                entries.iter().find(|entry| {
                    entry.status == VcsChangeStatus::Untracked
                        && entry.path.ends_with('/')
                        && path.starts_with(entry.path.as_str())
                })
            })
            .map(|entry| {
                let mut found = entry.clone();
                // Reported under the path the caller asked about, not the directory that stands for
                // it: the reply's `path` is what a client keys the file on.
                found.path = path.to_owned();
                found
            });

        // `git status` names an untracked directory with a trailing separator and a file without
        // one, which is the only thing that distinguishes the two here — both are `??`.
        let untracked = entry
            .as_ref()
            .is_some_and(|entry| entry.status == VcsChangeStatus::Untracked);
        /*
          **Both names of a rename, for the reason the patch below asks for both.** A pathspec naming
          only the new path switches rename detection off for that invocation, so `--numstat` answers
          `27  0  new.txt` for a pure `R100` rename — a whole-file addition, which is what the patch
          beside it was already fixed not to say. Measured. (Raised by an independent review; the
          patch half had the fix and the counts half did not.)
        */
        let rename_source = entry.as_ref().and_then(|entry| entry.original.clone());
        let mut names: Vec<String> = vec!["--".to_owned(), literal.clone()];
        if let Some(source) = rename_source.as_deref() {
            names.push(literal_pathspec(source));
        }
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut unstaged_args = vec!["diff", "--numstat", "-z"];
        unstaged_args.extend(names.iter().copied());
        let mut staged_args = vec!["diff", "--cached", "--numstat", "-z"];
        staged_args.extend(names.iter().copied());
        let unstaged = self
            .tolerant(root, &unstaged_args)
            .await?
            .map_or_else(Vec::new, |out| parse_numstat_z(&out));
        let staged = self
            .tolerant(root, &staged_args)
            .await?
            .map_or_else(Vec::new, |out| parse_numstat_z(&out));
        let counts = if untracked {
            // An untracked file has no numstat row at all, so both its line counts and its
            // binary flag come from the `--no-index` probe. An untracked *directory* has neither —
            // it is not a file, and `git status` names it with a trailing separator — so the probe
            // is skipped for one and the counts stay absent, which is what `VcsChange` promises.
            if path.ends_with('/') {
                None
            } else {
                self.untracked_probe(root, path).await
            }
        } else {
            counts_for(&unstaged, &staged, path)
        };
        let binary = counts.is_some_and(Counts::binary);

        let patch = if binary {
            // A binary file's content is not a patch. The schema promises `""` here, and a client
            // that rendered the "Binary files differ" line as a diff would be showing prose in a
            // code viewer.
            String::new()
        } else if untracked {
            self.untracked_patch(root, path).await.unwrap_or_default()
        } else {
            // **Both names of a rename, when there is one.** A pathspec naming only the new path
            // switches rename detection off for that invocation — git needs the source present to
            // pair them — so a pure rename comes back as a whole-file addition under the new name,
            // contradicting the `renamed` status beside it. Measured: `git show <sha> -- new.txt`
            // prints `new file mode` for a `R100` rename, while `-- old.txt new.txt` prints
            // `rename from`/`rename to`. (Raised by an independent review.)
            let mut pathspecs = vec!["--".to_owned(), literal.clone()];
            if let Some(old) = entry.as_ref().and_then(|entry| entry.original.as_deref()) {
                pathspecs.push(literal_pathspec(old));
            }
            let tail: Vec<&str> = pathspecs.iter().map(String::as_str).collect();
            let mut unstaged_args = vec!["diff"];
            unstaged_args.extend(tail.iter().copied());
            let mut staged_args = vec!["diff", "--cached"];
            staged_args.extend(tail.iter().copied());
            let mut patch = self
                .tolerant(root, &unstaged_args)
                .await?
                .unwrap_or_default();
            let staged_patch = self.tolerant(root, &staged_args).await?.unwrap_or_default();
            if !staged_patch.is_empty() {
                patch.push_str(&staged_patch);
            }
            patch
        };

        let file = VcsDiffFile {
            added: counts.and_then(|counts| counts.added),
            binary: binary.then_some(true),
            old_path: entry.as_ref().and_then(|entry| entry.original.clone()),
            patch,
            path: path.to_owned(),
            removed: counts.and_then(|counts| counts.removed),
            status: entry
                .as_ref()
                .map_or(VcsChangeStatus::Modified, |entry| entry.status),
        };
        // One file, so the cap can only bite on the bytes — and when it does, the patch is cut
        // rather than the reply being a failure. A webview handed a forty-megabyte patch is a
        // webview that stops responding, and the first slice of it is more use than nothing.
        let (files, cut, omitted) = cap_patch(vec![file], budget);
        // `total` is 1 because a worktree target *is* one file. The request's `fileOffset` is
        // ignored rather than refused — see `VcsDiffCmd.fileOffset` — so a caller that sends one
        // gets the file it named, which is the thing it asked about.
        Ok((files, cut, omitted, 1))
    }

    /// Every file one commit touched.
    ///
    /// `git show` rather than `git diff <sha>^ <sha>`, because the latter does **not** work for a
    /// root commit: `^` names no parent, and git exits 128 with "ambiguous argument". `show`
    /// answers a root commit as an all-additions patch, which is the truth about it — and that is
    /// the case a first commit on a fresh branch hits immediately.
    ///
    /// The file list comes from `--name-status -z` rather than from the patch's own `diff --git`
    /// headers, because a path may contain a newline and the header form is then ambiguous while
    /// git's machine-readable listing is not. Two `show` runs rather than one: `--patch` and
    /// `--name-status` interleave their output in a way that has to be re-parsed to separate, which
    /// is a parser for a format git already has a parser flag for.
    async fn diff_commit(
        &self,
        root: &Path,
        sha: &str,
        budget: usize,
        offset: usize,
    ) -> Result<(Vec<VcsDiffFile>, bool, usize, usize), Failed> {
        let listing = self
            .checked(root, &["show", "--format=", "--name-status", "-z", sha])
            .await?;
        let counts = self
            .tolerant(root, &["show", "--format=", "--numstat", "-z", sha])
            .await?
            .map_or_else(Vec::new, |out| parse_numstat_z(&out));

        // **The offset is applied to the listing, not to the reply.** Skipping after the fact would
        // read and patch every file before the window, which is the work this field exists to avoid
        // — a caller paging a 5,000-file commit would pay for all of it on every page.
        let listing = parse_name_status_z(&listing);
        let total = listing.len();
        let window = listing.into_iter().skip(offset);
        let mut files: Vec<VcsDiffFile> = Vec::new();
        let mut truncated = false;
        for (path, status, old_path) in window {
            if files.len() >= VCS_DIFF_FILE_LIMIT {
                truncated = true;
                break;
            }
            let counts = counts_for(&counts, &[], &path);
            let binary = counts.is_some_and(Counts::binary);
            let patch = if binary {
                String::new()
            } else {
                // **Both names of a rename**, for the reason `diff_worktree` records: a pathspec
                // naming only the new path switches rename detection off for that invocation, and a
                // pure rename then comes back as a whole-file addition that contradicts the
                // `renamed` status beside it. Caught by this module's own test rather than by
                // review — the reviewer's finding named the worktree path, and the commit path had
                // the same defect.
                let literal = literal_pathspec(&path);
                let mut args = vec![
                    "show".to_owned(),
                    "--format=".to_owned(),
                    "--patch".to_owned(),
                    "--no-color".to_owned(),
                    sha.to_owned(),
                    "--".to_owned(),
                    literal,
                ];
                if let Some(old) = old_path.as_deref() {
                    args.push(literal_pathspec(old));
                }
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                self.tolerant(root, &args).await?.unwrap_or_default()
            };
            files.push(VcsDiffFile {
                added: counts.and_then(|counts| counts.added),
                binary: binary.then_some(true),
                old_path,
                patch,
                path,
                removed: counts.and_then(|counts| counts.removed),
                status,
            });
        }
        let (files, cut, omitted) = cap_patch(files, budget);
        Ok((files, truncated || cut, omitted, total))
    }

    /// Whether an untracked file is binary, and its line counts.
    ///
    /// `git diff --no-index` against `/dev/null` is the only command that will diff a file git does
    /// not track, and it is where both answers come from. Its exit code is **1** when the files
    /// differ, which is always here, so this is not a [`Self::soft`] run — that filter is on success
    /// and would throw the answer away with the exit code.
    ///
    /// Takes a **plain path**, not the `:(literal)` pathspec the other calls use: `--no-index`
    /// compares filesystem paths and fails on the magic (`Could not access ':(literal)…'`, measured).
    /// It globs nothing — a path it cannot find is an error, not a pattern match — so a literal
    /// path is also the safe one here, and `--` is what keeps it out of option position.
    async fn untracked_probe(&self, root: &Path, path: &str) -> Option<Counts> {
        let result = self
            .no_index(root, &["--numstat", "-z", "--", "/dev/null", path])
            .await?;
        parse_numstat_z(&result.stdout)
            .into_iter()
            .next()
            .map(|row| Counts {
                added: if row.binary { None } else { row.added },
                removed: if row.binary { None } else { row.removed },
                // `-` is numstat's binary marker, which is the whole question being asked.
                binary: row.binary,
            })
    }

    /// An untracked file's whole content, as an added-file patch.
    ///
    /// `git diff --no-index` against `/dev/null` produces exactly the shape a client expects — `new
    /// file mode`, `--- /dev/null`, `+++ b/<path>` — with git doing the header formatting rather
    /// than this file inventing one. A binary file gets git's "Binary files differ" prose instead of
    /// a patch, which the caller discards by the flag its probe already read.
    async fn untracked_patch(&self, root: &Path, path: &str) -> Option<String> {
        let result = self.no_index(root, &["--", "/dev/null", path]).await?;
        // **A directory answers nothing, and that is not a patch.** `git diff --no-index` on one
        // exits 1 with an empty stdout and `error: Could not access '<dir>/null'` on stderr — a
        // shape this crate's own probe measured. Reporting it as an empty patch would draw a
        // session's new folder as an empty file, so it is reported as no patch at all and the
        // caller falls back to the pathspec diff, which is also empty. `git status` names an
        // untracked directory with a trailing separator; a file never ends in one.
        if path.ends_with('/') || result.stdout.is_empty() {
            return None;
        }
        Some(result.stdout)
    }

    /// `git diff --no-index`, whose exit status is data rather than a verdict.
    ///
    /// `1` means the two files differ, which is what every call here is asking about; `> 1` is where
    /// git puts a real failure. Both operands follow `--`, so neither is read as an option.
    async fn no_index(&self, root: &Path, args: &[&str]) -> Option<RunResult> {
        let mut argv = vec!["diff", "--no-index", "--no-ext-diff", "--no-textconv"];
        argv.extend_from_slice(args);
        let result = self.git(root, &argv).await.ok()?;
        (result.code <= 1).then_some(result)
    }

    /// The whole `vcs.remote` read.
    async fn remote_read(&self, cwd: &str) -> Result<Remote, Failed> {
        let dir = Path::new(cwd);
        // "Origin, if there is one" — and a repository with no origin is an answer, not a failure,
        // so a failed `get-url` is `None` here rather than an error.
        let remote_url = self
            .tolerant(dir, &["remote", "get-url", "origin"])
            .await?
            .map(|out| out.trim().to_owned())
            .filter(|url| !url.is_empty());
        let Some(remote_url) = remote_url else {
            return Ok(Remote::default());
        };
        let github = parse_github_remote(&remote_url);
        let mut remote = Remote {
            remote_url: Some(remote_url),
            github,
            ..Remote::default()
        };
        // **Only when the host is GitHub**, and best-effort from there: everything below can fail
        // without making this reply an error. A missing `gh` is not a defect in the session, and a
        // card reporting one would be wrong about the person's machine.
        let Some(slug) = remote.github.clone() else {
            return Ok(remote);
        };
        // The branch comes from git, but it still reaches `gh` as an argument after `--head`, so it
        // still goes through the same kind of guard `parse_target` applies: a branch starting with
        // `-` is refused before any process exists. A detached HEAD has no branch to ask about.
        //
        // The `?` is not incidental: a `git` that could not be *asked* is a failure of this read,
        // and only a git that answered "no branch" is the `unavailable` below. The two used to be
        // the same `None`, which made a timeout look like a detached checkout.
        let branch = self
            .tolerant(dir, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await?
            .unwrap_or_default();
        if branch.is_empty() || branch == "HEAD" {
            remote.unavailable = Some("the checkout is not on a branch".to_owned());
            return Ok(remote);
        }
        let branch = branch.as_str();
        if let Err(reason) = reject_dash(branch, "the branch name") {
            remote.unavailable = Some(reason);
            return Ok(remote);
        }
        match gh_prs(&self.gh, &slug, branch).await {
            Ok(prs) => remote.prs = Some(prs),
            Err(reason) => remote.unavailable = Some(reason),
        }
        self.resolve_issue_refs(dir, &slug, &mut remote).await;
        Ok(remote)
    }

    /// The `#N` references this branch's recent commits carry, and the issues among them.
    ///
    /// **Best-effort end to end, and never a failure of the read.** The references are read from the
    /// same `git log` the summary shows, so a history that cannot be read simply has none; and the
    /// forge is asked only when the pull-request read has already proved `gh` is present and signed
    /// in. When it has not, the numbers are still reported — they are facts about the commits — and
    /// `issuesUnavailable` carries the PR read's own reason, because it is the same `gh`.
    async fn resolve_issue_refs(
        &self,
        dir: &Path,
        slug: &VcsRemoteResultGithub,
        remote: &mut Remote,
    ) {
        let root = match self.tolerant(dir, &["rev-parse", "--show-toplevel"]).await {
            Ok(Some(root)) => strip_terminator(&root).to_owned(),
            _ => return,
        };
        // Normalize to platform separators, as `vcs.summary` does (#1189).
        let root = native_spelling(&root);
        let Ok((commits, _)) = self.commits(Path::new(&root)).await else {
            return;
        };
        let numbers = referenced_numbers(&commits);
        if numbers.is_empty() {
            return;
        }
        remote.referenced_numbers = Some(numbers.clone());
        // **Its own question, so its own answer.** A failed pull-request listing does not mean the
        // forge cannot be asked about issues: the two are different reads that can succeed
        // independently, and gating this one on that one would lose confirmed issue rows to a
        // transient failure on a question nobody asked. The one case that *is* shared is the
        // forge being unreachable at all, which this read discovers for itself.
        match gh_issues(&self.gh, slug, &numbers).await {
            Ok(issues) => remote.issues = Some(issues),
            Err(reason) => remote.issues_unavailable = Some(reason),
        }
    }
}

/* ------------------------------------------------------------------ *
 * Answers
 * ------------------------------------------------------------------ */

/// A read that could not produce a repository.
///
/// `NotRepo` is split out of `Failed` rather than being one, because it is not a failure at all: it
/// is the answer "this session is not in a git repository", which the wire spells `notRepo: true`.
/// Collapsing the two would put an error banner on every session in `/tmp`.
enum SummaryRead {
    /// Boxed because the summary is an order of magnitude larger than the other arm — clippy's
    /// `large_enum_variant` — and every non-repository answer would otherwise carry the whole
    /// struct's worth of stack for nothing.
    Repo(Box<VcsRepoSummary>),
    NotRepo,
}

/// A read that failed, carrying the sentence the caller is told.
struct Failed(String);

/// `--show-toplevel`'s answer in this platform's own spelling (#1189).
///
/// git prints a Windows root with `/` (`C:/work/repo`), while every other path this module reports
/// -- `mainRoot`, which comes from `cadre_vcs::repo_root` joining components -- is spelled with
/// `\`. A client comparing the two as strings would see two directories where there is one.
///
/// A character replacement, not a rebuild from `components()`, and both halves of that are the
/// point. On Windows `/` is always a separator and never part of a name, so the replacement is
/// exact -- and a rebuild is not: a `Prefix` component keeps its original spelling, so a UNC root
/// `//server/share/repo` came back as `//server/share\repo` (found in review). On POSIX it is the
/// identity, where a rebuild would also have normalised a leading `//`, which POSIX lets mean
/// something else, in the very path every later command runs `-C`.
fn native_spelling(root: &str) -> String {
    if cfg!(windows) {
        root.replace('/', "\\")
    } else {
        root.to_owned()
    }
}

/// A `git` reply with the newline git writes removed, and **nothing else**.
///
/// `str::trim` is the obvious call and is wrong here: these outputs are *paths*, and a repository
/// whose root ends in a space (legal, and reproduced against a real git before this was written)
/// would have that space eaten — after which every subsequent command runs in a directory that does
/// not exist, or in a different one that does.
///
/// The `\r\n` form is deliberately **not** stripped either, which an earlier version got wrong:
/// git terminates with `\n` on every platform, so a `\r` before it is a byte of the *path* — a
/// directory named `root\r` is legal on POSIX and prints back as `…/root\r\n`. Removing two bytes
/// would corrupt it exactly the way `trim` did. A Windows checkout is unaffected: git writes
/// forward slashes in these paths even there.
fn strip_terminator(out: &str) -> &str {
    out.strip_suffix('\n').unwrap_or(out)
}

/// The reason one `git` run failed: stderr first, then stdout, trimmed — the shape
/// `RunResult::message` already builds for the provider's own errors.
fn describe(result: &RunResult) -> String {
    let message = result.message();
    if message.is_empty() {
        format!("git exited {}", result.code)
    } else {
        message
    }
}

/// The fields every `vcs.summary` reply carries, so the four arms cannot disagree about them.
fn summary_reply(cmd: &VcsSummaryCmd) -> VcsSummaryResult {
    VcsSummaryResult {
        error: None,
        not_repo: None,
        repo: None,
        request_id: cmd.request_id.clone(),
        session_id: cmd.session_id.clone(),
        r#type: VcsSummaryResult::TYPE.to_owned(),
    }
}

/// A `vcs.summary` reply carrying a reason instead of a repository.
fn summary_failed(cmd: &VcsSummaryCmd, reason: &str) -> VcsSummaryResult {
    VcsSummaryResult {
        error: Some(reason.to_owned()),
        ..summary_reply(cmd)
    }
}

/// A `vcs.diff` reply carrying a reason instead of a patch.
fn diff_failed(cmd: &VcsDiffCmd, reason: &str) -> VcsDiffResult {
    VcsDiffResult {
        error: Some(reason.to_owned()),
        files: Vec::new(),
        // Nothing was read, so nothing was cut: a failure is not a truncation, and reporting
        // `omittedFiles` here would tell a caller to narrow a question that never ran.
        patch_truncated_files: None,
        total_files: None,
        request_id: cmd.request_id.clone(),
        session_id: cmd.session_id.clone(),
        target: cmd.target.clone(),
        truncated: None,
        r#type: VcsDiffResult::TYPE.to_owned(),
    }
}

/// A `vcs.remote` reply carrying a reason instead of a remote.
fn remote_failed(cmd: &VcsRemoteCmd, reason: &str) -> VcsRemoteResult {
    VcsRemoteResult {
        error: Some(reason.to_owned()),
        github: None,
        issues: None,
        issues_unavailable: None,
        prs: None,
        referenced_numbers: None,
        remote_url: None,
        request_id: cmd.request_id.clone(),
        session_id: cmd.session_id.clone(),
        unavailable: None,
        r#type: VcsRemoteResult::TYPE.to_owned(),
    }
}

/// The `vcs.summary` reply a caller who may not read this machine gets.
#[must_use]
pub fn summary_refusal(cmd: &VcsSummaryCmd) -> VcsSummaryResult {
    summary_failed(cmd, "this machine is not shared with you")
}

/// The `vcs.diff` reply a caller who may not read this machine gets.
#[must_use]
pub fn diff_refusal(cmd: &VcsDiffCmd) -> VcsDiffResult {
    diff_failed(cmd, "this machine is not shared with you")
}

/// The `vcs.remote` reply a caller who may not read this machine gets.
#[must_use]
pub fn remote_refusal(cmd: &VcsRemoteCmd) -> VcsRemoteResult {
    remote_failed(cmd, "this machine is not shared with you")
}

/// A shared viewer asking for the forge read only the owner's credentials can make.
#[must_use]
pub fn remote_owner_only(cmd: &VcsRemoteCmd) -> VcsRemoteResult {
    remote_failed(
        cmd,
        "only this machine's owner can read GitHub through it; the owner can share review data from the GitHub plugin's settings",
    )
}

/* ------------------------------------------------------------------ *
 * The command matchers
 * ------------------------------------------------------------------ */

/// The `vcs.summary` command, if this is one.
#[must_use]
pub fn summary_command(command: &ClientCommand) -> Option<&VcsSummaryCmd> {
    match command {
        ClientCommand::VcsSummaryCmd(cmd) => Some(cmd),
        _ => None,
    }
}

/// The `vcs.diff` command, if this is one.
#[must_use]
pub fn diff_command(command: &ClientCommand) -> Option<&VcsDiffCmd> {
    match command {
        ClientCommand::VcsDiffCmd(cmd) => Some(cmd),
        _ => None,
    }
}

/// The `vcs.remote` command, if this is one.
#[must_use]
pub fn remote_command(command: &ClientCommand) -> Option<&VcsRemoteCmd> {
    match command {
        ClientCommand::VcsRemoteCmd(cmd) => Some(cmd),
        _ => None,
    }
}

/* ------------------------------------------------------------------ *
 * Targets
 * ------------------------------------------------------------------ */

/// A validated `vcs.diff` target.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// `worktree:<path>` — that file's uncommitted changes.
    Worktree(String),
    /// `commit:<sha>` — every file that commit touched.
    Commit(String),
    Checkout(CheckoutDiff),
    Branch(String, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckoutDiff {
    All,
    Staged,
    Unstaged,
}

/// Accept only complete branch refs (or HEAD), never revision syntax or arbitrary paths.
fn valid_comparison_ref(name: &str) -> bool {
    name == "HEAD"
        || name.len() <= 255
            && (name.starts_with("refs/heads/") || name.starts_with("refs/remotes/"))
            && !name.contains("..")
            && name
                .split('/')
                .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
            && !name.ends_with('.')
            && !name
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c) || c == '@')
}

/// Parse and validate a `vcs.diff` target.
///
/// **The guard is on the input, before any process exists**, and it is here rather than inside the
/// reading for that reason: a target that has reached `git` is already too late to refuse. Two
/// rules, one per half:
///
/// * **a sha** is 7..40 hex characters, git's own abbreviation range. Anything else is not an
///   object name, and `..`, `^` and `@{` are *revision syntax* that `--` does not close — a
///   separator cannot reach into a single argument — so the character class is the only thing that
///   can;
/// * **a path** may not begin with `-` (git reads one as an option wherever it sits: `--upload-pack=`
///   is a program to execute), may not contain a NUL or a newline (neither is a legal byte in a
///   path, and both break the `-z` framing the reader depends on), may not be empty, and may not
///   climb out of the checkout with `..`. It is passed after `--` as well, but `--` alone does not
///   stop every subcommand reading a leading dash as an option, so both are applied.
///
/// The prefix is split at the **first** colon. Splitting at the last would read a path containing
/// one — `dir:name.txt`, or `C:\…` if a client ever sends one — as a sha.
pub fn parse_target(raw: &str) -> Result<Target, String> {
    if raw.starts_with('-') {
        return Err("a diff target may not begin with a dash".to_owned());
    }
    let Some((kind, value)) = raw.split_once(':') else {
        return Err("a diff target must be `worktree:<path>` or `commit:<sha>`".to_owned());
    };
    match kind {
        "worktree" => validate_path(value).map(Target::Worktree),
        "commit" => validate_sha(value).map(Target::Commit),
        "uncommitted" if value.is_empty() => Ok(Target::Checkout(CheckoutDiff::All)),
        "staged" if value.is_empty() => Ok(Target::Checkout(CheckoutDiff::Staged)),
        "unstaged" if value.is_empty() => Ok(Target::Checkout(CheckoutDiff::Unstaged)),
        "branch" => {
            let (base, head) = value
                .split_once(':')
                .filter(|(base, head)| valid_comparison_ref(base) && valid_comparison_ref(head))
                .ok_or_else(|| "a branch diff requires two branch refs or HEAD".to_owned())?;
            Ok(Target::Branch(base.to_owned(), head.to_owned()))
        }
        other => Err(format!(
            "unknown diff target kind `{other}`; expected `worktree` or `commit`"
        )),
    }
}

/// A path a caller named, checked as [`parse_target`] describes.
fn validate_path(path: &str) -> Result<String, String> {
    if path.is_empty() {
        return Err("the path in a diff target is empty".to_owned());
    }
    reject_dash(path, "a path")?;
    if path.contains('\0') {
        return Err("a path may not contain a NUL byte".to_owned());
    }
    if path.contains('\n') || path.contains('\r') {
        return Err("a path may not contain a newline".to_owned());
    }
    if path.split(['/', '\\']).any(|part| part == "..") {
        return Err("a path may not climb out of the checkout with `..`".to_owned());
    }
    Ok(path.to_owned())
}

/// A commit abbreviation, checked as [`parse_target`] describes.
fn validate_sha(sha: &str) -> Result<String, String> {
    if sha.len() < 7 || sha.len() > 40 {
        return Err("a commit target must be a 7 to 40 character object name".to_owned());
    }
    if !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("a commit target must be hexadecimal".to_owned());
    }
    Ok(sha.to_owned())
}

/// Whether `path` may be read at all: relative, with no symlinked **directory** on the way in.
///
/// Textual checks are not enough, which is the whole reason this exists. `git diff --no-index` runs
/// against the *filesystem*, so a path like `sub/link/file` — where `sub/` is untracked and `link`
/// is a symlink to `/etc` — passes [`validate_path`] (no `..`, no leading dash, no newline) and then
/// reads a file outside the repository entirely. Reproduced against a real git on exactly that
/// fixture before this was written.
///
/// # Ancestors, not the leaf, and why the difference is load-bearing
///
/// * an **intermediate** symlink is the escape, and is what this refuses;
/// * a **leaf** symlink is neither an escape nor even read through: git diffs the link's own text
///   (`new file mode 120000`, `+/etc/hosts`) rather than its target, so resolving the whole path —
///   which `canonicalize` does, and which an earlier version of this function did — refuses an
///   ordinary entry a session really has. Reproduced against a real git in both directions.
///
/// Only `symlink_metadata` on each ancestor is asked, which does not follow a link itself, so a
/// checkout whose *root* is reached through a symlink (`/tmp` → `/private/tmp` on macOS) is
/// unaffected: that resolution is git's own and the paths compared here are relative to it.
///
/// # What it does not close, written down rather than implied
///
/// The check and the `--no-index` read are separate filesystem operations, so a directory that
/// becomes a symlink *between* them is still followed. That is a check/use race, and only
/// filesystem-level confinement — `openat` with `O_NOFOLLOW` on each component, handing the reader a
/// pinned descriptor — would close it; that is a different design for this call rather than one more
/// line of validation, and this path only ever *reads*. Recorded because an independent review
/// raised it, and a gap that is written down is one the next reader can weigh; the guard's job is
/// the target string, which is what a client can actually control. A missing ancestor is allowed (it
/// can be traversed by nothing) and so is a path that does not exist, which is why "the file was
/// deleted" reads as an empty diff rather than an error.
fn path_is_inside(root: &Path, path: &str) -> bool {
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return false;
    }
    let Some(parent) = candidate.parent() else {
        // A bare filename has no directory to traverse.
        return true;
    };
    parent.ancestors().all(|ancestor| {
        if ancestor.as_os_str().is_empty() {
            return true;
        }
        // Fails to stat => nothing exists there => nothing can be traversed through it.
        !std::fs::symlink_metadata(root.join(ancestor))
            .is_ok_and(|meta| meta.file_type().is_symlink())
    })
}

/// A client-supplied path, as a **literal** pathspec.
///
/// `git diff -- <path>` does not compare a filename: it applies a *pathspec*, and a pathspec is a
/// pattern. `worktree:*` passes every check in [`parse_target`] and then selects every file in the
/// repository, which the reply would report under one filename; a real file called `we[ird].txt` is
/// worse, because the pattern silently matches something else instead. `:(literal)` turns the magic
/// off, and `--` still keeps the argument from being read as an option or a revision. (Raised by an
/// independent review, and reproduced against a real git: `git diff -- 'a*'` and
/// `git diff -- ':(literal)a*'` differ.)
fn literal_pathspec(path: &str) -> String {
    format!(":(literal){path}")
}

/// Refuse an argument that git would read as an option, whoever supplied it.
///
/// Shared by the two places an attacker-influenced string becomes an argv entry — a diff path and a
/// branch name handed to `gh` — so the two cannot drift into disagreeing about what a dash means.
fn reject_dash(value: &str, what: &str) -> Result<(), String> {
    if value.starts_with('-') {
        return Err(format!("{what} may not begin with a dash"));
    }
    Ok(())
}

/* ------------------------------------------------------------------ *
 * Parsers
 * ------------------------------------------------------------------ */

/// One `git status --porcelain=v1 -z` record, reduced to what this wire needs.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StatusEntry {
    /// The current path; for a rename, the new one.
    path: String,
    /// The pre-rename path, when git supplied one.
    original: Option<String>,
    /// The status as the wire spells it.
    status: VcsChangeStatus,
}

/// The seven unmerged XY codes, from `git status`'s documentation — the same set
/// `cadre_vcs::git_provider` uses, so the two surfaces cannot classify a conflict differently.
const UNMERGED: [&str; 7] = ["DD", "AU", "UD", "UA", "DU", "AA", "UU"];

/// Parse `git status --porcelain=v1 -z`.
///
/// Each record is `XY<space>PATH\0`; for a rename or copy, the *next* NUL-terminated field is the
/// original path, in that order — git documents the reversal of its non-`-z` form. A record shorter
/// than three bytes is dropped rather than guessed at: git never emits one, so seeing one means this
/// parser and that git disagree, and inventing a status for a path is worse than reporting one fewer
/// change.
///
/// Deliberately separate from `cadre_vcs::git_provider`'s own `parse_status_z`: that one is private
/// to its module and answers a different enum (`FileEntryStatus`, which has a `clean` arm this wire
/// type has no use for). Making it public to share would mean changing what it returns. What the two
/// share is the *grammar*, which [`the_parsers_read_what_git_actually_prints`] pins with output a
/// real git produced.
fn parse_status_z(stdout: &str) -> Vec<StatusEntry> {
    let mut entries = Vec::new();
    let mut fields = stdout.split('\0');
    while let Some(record) = fields.next() {
        if record.len() < 3 || !record.is_char_boundary(2) {
            continue;
        }
        let (xy, rest) = record.split_at(2);
        let path = rest.strip_prefix(' ').unwrap_or(rest);
        let original = if xy.contains('R') || xy.contains('C') {
            fields.next().map(str::to_string)
        } else {
            None
        };
        entries.push(StatusEntry {
            status: status_of(xy),
            original,
            path: path.to_string(),
        });
    }
    entries
}

/// Parse the `git log --format=…` records of [`GitView::commits`].
///
/// Split out from the command so the format's hostile cases — a subject or an author containing the
/// separator, and more rows than the cap — are unit-tested without a repository that would have to
/// be made to produce them.
fn parse_log(stdout: &str) -> (Vec<VcsCommit>, bool) {
    let mut commits = parse_log_records(stdout);
    let truncated = commits.len() > VCS_COMMIT_LIMIT;
    commits.truncate(VCS_COMMIT_LIMIT);
    (commits, truncated)
}

/// Every record of a `git log -z --format=…` stream, uncapped. See [`parse_log`].
fn parse_log_records(stdout: &str) -> Vec<VcsCommit> {
    // **`-z` terminates every record**, including the last, so the stream is a flat NUL-separated
    // field list in fives — records are not on one side and fields on the other.
    //
    // **Only the trailing terminator is dropped, never an interior empty field.** A commit may have
    // an empty subject (`git commit --allow-empty-message`, which git accepts and history really
    // contains), so `filter(|f| !f.is_empty())` would delete it and then mis-align every field after
    // it — and every *record* after it, since the groups shift by one. Stripping the one empty field
    // the final `-z` produces is enough, and the group check below still catches a real mismatch.
    // (Raised by an independent review; an empty subject was committed against a real git to
    // confirm the two cases are distinguishable.)
    let mut fields: Vec<&str> = stdout.split(FIELD_SEP).collect();
    if fields.last() == Some(&"") {
        fields.pop();
    }
    /*
      Iterated by a real window rather than by index, so the field order is stated once and the
      compiler is the one that counts. `as_chunks` (clippy's `chunks_exact_to_as_chunks`) is a
      nightly-adjacent convenience; a `while let` over a `(first, rest)` pattern is stable, has no
      unchecked index, and reads in the same order `--format` above names.
    */
    let mut commits = Vec::new();
    let mut rest = fields.as_slice();
    while let [sha, short_sha, subject, author, at, tail @ ..] = rest {
        commits.push(VcsCommit {
            sha: (*sha).to_owned(),
            short_sha: (*short_sha).to_owned(),
            subject: (*subject).to_owned(),
            author: (*author).to_owned(),
            at: (*at).to_owned(),
        });
        rest = tail;
    }
    commits
}

/// The wire status for one XY code.
///
/// The ordering is load-bearing and is `git_provider`'s: `AM` (added, then modified in the worktree)
/// has to answer `added`, so `A` is tested before `M`. `C` (copied) and `T` (typechange) have no arm
/// on this wire either and fall through to `modified`, which is what the provider does with them.
fn status_of(xy: &str) -> VcsChangeStatus {
    if xy == "??" {
        return VcsChangeStatus::Untracked;
    }
    if xy.contains('U') || UNMERGED.contains(&xy) {
        return VcsChangeStatus::Conflicted;
    }
    for (needle, status) in [
        ('R', VcsChangeStatus::Renamed),
        ('D', VcsChangeStatus::Deleted),
        ('A', VcsChangeStatus::Added),
        ('M', VcsChangeStatus::Modified),
    ] {
        if xy.contains(needle) {
            return status;
        }
    }
    VcsChangeStatus::Modified
}

/// One `git diff --numstat -z` row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct NumStat {
    path: String,
    added: Option<i64>,
    removed: Option<i64>,
    binary: bool,
}

/// Line counts for one path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Counts {
    added: Option<i64>,
    removed: Option<i64>,
    binary: bool,
}

impl Counts {
    fn binary(self) -> bool {
        self.binary
    }
}

/// Parse `git diff --numstat -z`.
///
/// Each record is `added\tremoved\tPATH\0`, or `-\t-\tPATH\0` for a binary file. A record whose
/// path field is empty is the shape git emits **for a rename**: the record ends after the second
/// tab and the old and new names follow as further NUL-terminated fields, in that order. Both are
/// read, and the entry is keyed under the *new* name — the file the working tree has, which is what
/// `git status` also reports and what a pathspec will match.
fn parse_numstat_z(stdout: &str) -> Vec<NumStat> {
    let mut out = Vec::new();
    let mut fields = stdout.split('\0');
    while let Some(record) = fields.next() {
        if record.is_empty() {
            continue;
        }
        let mut parts = record.splitn(3, '\t');
        let (Some(added), Some(removed)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Some(path) = parts.next() else {
            continue;
        };
        let binary = added == "-" || removed == "-";
        let (added, removed) = if binary {
            (None, None)
        } else {
            (added.parse::<i64>().ok(), removed.parse::<i64>().ok())
        };
        if path.is_empty() {
            // A rename: the names are the next two fields, old then new.
            let _old = fields.next();
            let Some(new) = fields.next() else {
                continue;
            };
            out.push(NumStat {
                added,
                binary,
                path: new.to_string(),
                removed,
            });
            continue;
        }
        out.push(NumStat {
            added,
            binary,
            path: path.to_string(),
            removed,
        });
    }
    out
}

/// Parse `git show --name-status -z`: alternating status and path fields.
///
/// Returns `(path, status, old_path)`, naming the file the commit *left behind* for a rename. The
/// order is **old then new** here, the opposite of `git status`'s `-z` form — a difference a real
/// `git` produced in this module's own tests rather than one read out of the documentation, which is
/// why both directions are pinned there.
fn parse_name_status_z(stdout: &str) -> Vec<(String, VcsChangeStatus, Option<String>)> {
    let mut out = Vec::new();
    let mut fields = stdout.split('\0');
    while let Some(status) = fields.next() {
        if status.is_empty() {
            continue;
        }
        let Some(first) = fields.next() else {
            break;
        };
        if first.is_empty() {
            continue;
        }
        // `R100`/`C75` carry a similarity score; the letter is the first character either way.
        let letter = status.chars().next().unwrap_or('M');
        let status = match letter {
            'A' => VcsChangeStatus::Added,
            'D' => VcsChangeStatus::Deleted,
            'R' | 'C' => VcsChangeStatus::Renamed,
            'U' => VcsChangeStatus::Conflicted,
            _ => VcsChangeStatus::Modified,
        };
        if letter == 'R' || letter == 'C' {
            // Old, then new: the second field is the rename's *source*, and the field after it is
            // the file the commit left.
            let Some(new) = fields.next() else {
                break;
            };
            out.push((new.to_string(), status, Some(first.to_string())));
            continue;
        }
        out.push((first.to_string(), status, None));
    }
    out
}

/// `behind<TAB>ahead` from `git rev-list --left-right --count A...HEAD`.
///
/// Returned `(behind, ahead)` — the left side is the commits reachable from `A` alone, which is
/// what the branch is *missing*.
fn parse_counts(line: &str) -> Option<(i64, i64)> {
    let mut parts = line.split_whitespace();
    let behind = parts.next()?.parse::<i64>().ok()?;
    let ahead = parts.next()?.parse::<i64>().ok()?;
    Some((behind, ahead))
}

/// The counts for one path, summed across the two numstat listings.
///
/// A path absent from both is `None`, which is the honest answer for an untracked file: it has no
/// diff, so it has no line counts, and reporting zero would be a claim about it.
fn counts_for(unstaged: &[NumStat], staged: &[NumStat], path: &str) -> Option<Counts> {
    let mut found = false;
    let mut binary = false;
    let mut added = 0i64;
    let mut removed = 0i64;
    for row in unstaged.iter().chain(staged.iter()) {
        if row.path != path {
            continue;
        }
        found = true;
        if row.binary {
            binary = true;
            continue;
        }
        added += row.added.unwrap_or(0);
        removed += row.removed.unwrap_or(0);
    }
    if !found {
        return None;
    }
    if binary {
        // A binary file has no line counts, and the two listings disagreeing about whether it is
        // one is not a state git produces — so the flag is taken from either and the counts are
        // dropped rather than summed from whatever the non-binary rows claimed.
        return Some(Counts {
            added: None,
            removed: None,
            binary: true,
        });
    }
    Some(Counts {
        added: Some(added),
        removed: Some(removed),
        binary: false,
    })
}

/// Apply the total-patch-byte cap, against a caller-supplied budget.
///
/// Returns the files, whether anything was cut, and how many files the byte budget cut. The budget
/// is a parameter rather than the constant because `vcs.diff` serves two transports whose ceilings
/// are an order of magnitude apart — see `VCS_DIFF_MAX_BYTES_MAX` in `packages/protocol/src/vcs.ts`
/// for the two numbers and why one constant cannot be right for both.
///
/// The count is of **files whose patch the budget cut into or emptied** — both, because both mean
/// "this row is incomplete" to a caller, and counting only the emptied ones would report zero for a
/// single file cut in half. A caller distinguishes that from the *other* way a reply is cut: rows
/// absent past the file limit mean more files exist, and they call for a different next question.
fn cap_patch(mut files: Vec<VcsDiffFile>, budget: usize) -> (Vec<VcsDiffFile>, bool, usize) {
    let mut total = 0usize;
    let mut truncated = false;
    let mut omitted = 0usize;
    // **No `break` once the budget is spent.** An earlier version cut the file that crossed the
    // limit and stopped, which left every *later* file's patch untouched — so a commit touching
    // fifty files returned the cap plus the whole tail of it. The budget is exhausted for the rest
    // of the list instead, and each remaining file keeps its metadata (path, status, counts) with
    // an empty patch, which is what a client can still render. (Raised by an independent review.)
    for file in &mut files {
        let room = budget.saturating_sub(total);
        if file.patch.len() <= room {
            total += file.patch.len();
            continue;
        }
        // Cut on a character boundary: an offset inside a multi-byte character would make the whole
        // reply unserialisable, which is worse than a short patch.
        let mut end = room.min(file.patch.len());
        while end > 0 && !file.patch.is_char_boundary(end) {
            end -= 1;
        }
        file.patch.truncate(end);
        total += end;
        truncated = true;
        omitted += 1;
    }
    (files, truncated, omitted)
}

/* ------------------------------------------------------------------ *
 * The forge
 * ------------------------------------------------------------------ */

/// The parts of `vcs.remote` that come from git and `gh`, before the reply's fields are stamped.
#[derive(Default)]
struct Remote {
    remote_url: Option<String>,
    github: Option<VcsRemoteResultGithub>,
    prs: Option<Vec<VcsRemoteResultPrsItem>>,
    issues: Option<Vec<VcsRemoteResultIssuesItem>>,
    referenced_numbers: Option<Vec<i64>>,
    issues_unavailable: Option<String>,
    unavailable: Option<String>,
}

/* ------------------------------------------------------------------ *
 * Issue references
 * ------------------------------------------------------------------ */

/// The most `#N` references one `vcs.remote` reply resolves.
///
/// A bound on the GraphQL query's size as much as on the reply's: one alias per number, so an
/// unbounded list is a query whose length a commit history decides. Twenty commits rarely carry
/// more than a handful, and the first ones met (newest commits) are the ones a reader cares about.
pub const VCS_ISSUE_REF_LIMIT: usize = 20;

/// Every `#N` this subject references **in its own repository**, in the order they appear.
///
/// # What counts as a reference
///
/// GitHub's autolink rule, as far as it can be read without the forge: a `#` followed by digits,
/// where the `#` is **not** preceded by a word character, `/`, or `&`. Those three exclusions are
/// what keep `owner/repo#12` (another repository — this field is about this one), `abc#12` (an
/// anchor or a hash-tagged word), and `&#39;` (an HTML entity in a pasted subject) from reading as
/// references. The digits must end at a non-word character, so `#12abc` is not `#12`.
///
/// A leading zero is refused (`#012`), and so is `#0`: neither is a number GitHub issues.
///
/// # What this cannot tell
///
/// **Whether the number is an issue or a pull request.** `#123` names either, and nothing in the
/// subject says which. That question is the forge's, and [`gh_issues`] is what asks it.
#[must_use]
pub fn issue_refs(subject: &str) -> Vec<i64> {
    let bytes = subject.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'#' {
            i += 1;
            continue;
        }
        // `-`, `.` and `+` are excluded as well as the word characters: they are the punctuation a
        // **repository name** may end in (`o/gear-cadre#12`, `o/repo.old#3`), and `#12` there is a
        // reference in that repository, not in this one. A bare preceding `-` or `.` is treated the
        // same way: a subject that writes `see -#12` is not naming this repository's issue 12.
        let preceded_ok = i == 0 || {
            let prev = bytes[i - 1];
            !(prev.is_ascii_alphanumeric()
                || matches!(prev, b'_' | b'/' | b'&' | b'-' | b'.' | b'+'))
        };
        let start = i + 1;
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let followed_ok =
            end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if preceded_ok && end > start && followed_ok && bytes[start] != b'0' {
            // Nine digits is already past any issue number GitHub has issued; the cap is what keeps
            // `#99999999999999999999` from overflowing rather than a statement about real numbers.
            if end - start <= 9 {
                if let Ok(number) = subject[start..end].parse::<i64>() {
                    out.push(number);
                }
            }
        }
        i = end.max(i + 1);
    }
    out
}

/// The distinct references across a list of commits, newest commit first, capped.
///
/// The commits arrive newest first from `git log`, so a number met first is one the branch's most
/// recent work names — which is what survives the cap.
#[must_use]
pub fn referenced_numbers(commits: &[VcsCommit]) -> Vec<i64> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for commit in commits {
        for number in issue_refs(&commit.subject) {
            if seen.insert(number) {
                out.push(number);
                if out.len() == VCS_ISSUE_REF_LIMIT {
                    return out;
                }
            }
        }
    }
    out
}

/// The GraphQL document that resolves `numbers` in one round trip, one alias per number.
///
/// **`issueOrPullRequest`, not `issue`**, and that choice is the whole point of the query. `#123`
/// in a subject names a pull request as often as an issue; `issue(number:)` fails for a PR, and
/// `gh issue view` silently *returns* the PR (measured on `gh` 2.101 against this repository:
/// `gh issue view 1061` printed PR #1061 with `state: MERGED`). `issueOrPullRequest` answers both
/// and names which by `__typename`, so the reply says what each number is rather than this module
/// guessing.
///
/// The numbers are integers formatted by this function, never text from the commit — the only
/// caller-influenced strings are the owner and repository, which travel as GraphQL **variables**
/// (`-f owner=… -f name=…`), not spliced into the document.
#[must_use]
pub fn issues_query(numbers: &[i64]) -> String {
    let mut fields = String::new();
    for number in numbers {
        fields.push_str(&format!(
            "n{number}:issueOrPullRequest(number:{number}){{__typename ... on Issue{{number title url state}}}} "
        ));
    }
    format!(
        "query($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{fields}}}}}"
    )
}

/// `gh api graphql`'s reply into the issues it names, **dropping pull requests and the unknown**.
///
/// Three answers per alias, and each has one meaning:
///
/// - `{"__typename":"Issue", …}` — an issue, kept;
/// - `{"__typename":"PullRequest"}` — the number is a PR, dropped: the PR is listed elsewhere, and
///   calling it an issue is exactly the wrong claim this exists not to make;
/// - `null` — the forge has no such number in this repository, dropped. `gh` exits non-zero in
///   that case and still prints the whole `data` object, which is why the caller parses stdout
///   rather than trusting the exit code (also measured: exit 1, `data` present, an `errors` array
///   of `NOT_FOUND`).
///
/// **An alias that failed for any other reason is not an answer.** A `null` is "no such number"
/// only when the reply's `errors` say so; one that is `FORBIDDEN`, `RATE_LIMITED` or absent from
/// `errors` altogether (a partial failure) leaves the number *unresolved*, and reporting it as "not
/// an issue" is the same confident wrong answer this whole read exists to avoid. When any alias is
/// unresolved the reply is an `Err`, so the caller keeps the numbers as unchecked references and
/// says the forge could not be asked — see [`gh_issues`].
///
/// A reply with no `data.repository` at all is a failure — the repository could not be read, and
/// that is a sentence for `issuesUnavailable`, not an empty list.
fn parse_gh_issues(
    stdout: &str,
    numbers: &[i64],
) -> Result<Vec<VcsRemoteResultIssuesItem>, String> {
    let value: serde_json::Value =
        serde_json::from_str(stdout).map_err(|err| format!("gh's reply was not JSON: {err}"))?;
    let Some(repository) = value
        .get("data")
        .and_then(|data| data.get("repository"))
        .filter(|repo| repo.is_object())
    else {
        return Err("gh could not read this repository's issues".to_owned());
    };
    // The aliases the reply says could not be resolved because there is no such issue or pull
    // request. **Anything else — another error code, or no error named at all — is not that
    // answer**, and must not be read as "this number is not an issue".
    let not_found: std::collections::HashSet<String> = value
        .get("errors")
        .and_then(serde_json::Value::as_array)
        .map(|errors| {
            errors
                .iter()
                .filter(|error| {
                    error.get("type").and_then(serde_json::Value::as_str) == Some("NOT_FOUND")
                })
                .filter_map(|error| {
                    error
                        .get("path")
                        .and_then(serde_json::Value::as_array)
                        .and_then(|path| path.last())
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    for number in numbers {
        let alias = format!("n{number}");
        let Some(node) = repository.get(&alias) else {
            return Err(format!("gh left the lookup of #{number} unanswered"));
        };
        if node.is_null() {
            if not_found.contains(&alias) {
                continue;
            }
            return Err(format!("gh could not answer for #{number}"));
        }
        if node.get("__typename").and_then(serde_json::Value::as_str) != Some("Issue") {
            continue;
        }
        let Some(item) = (|| {
            Some(VcsRemoteResultIssuesItem {
                number: node.get("number")?.as_i64()?,
                title: node.get("title")?.as_str()?.to_owned(),
                url: web_url(node.get("url")?.as_str()?)?,
                state: node
                    .get("state")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
            })
        })() else {
            return Err(format!("gh's answer for #{number} was not an issue"));
        };
        out.push(item);
    }
    Ok(out)
}

/// Resolve the referenced numbers against the forge. See [`issues_query`] for why this shape.
///
/// **Its own deadline**, not the pull requests' — they are separate questions, and a slow listing
/// must not cost the issues their answer or the other way round. `gh auth status` is not re-run:
/// the caller only reaches here once the PR read has established `gh` is present and signed in,
/// and a second check would double the cost of the common case to re-ask a settled question.
async fn gh_issues(
    program: &std::ffi::OsStr,
    slug: &VcsRemoteResultGithub,
    numbers: &[i64],
) -> Result<Vec<VcsRemoteResultIssuesItem>, String> {
    let query = format!("query={}", issues_query(numbers));
    let owner = format!("owner={}", slug.owner);
    let name = format!("name={}", slug.repo);
    let out = gh(
        program,
        &["api", "graphql", "-f", &query, "-f", &owner, "-f", &name],
        GH_TIMEOUT,
    )
    .await?;
    // Parsed even on a non-zero exit — see `parse_gh_issues`: a number the repository does not have
    // makes `gh` exit 1 with a complete `data` object. Only when stdout carries no repository is
    // this a failure, and then the reason is `gh`'s own.
    match parse_gh_issues(&out.stdout, numbers) {
        Ok(issues) => Ok(issues),
        Err(_) if !out.succeeded() => Err(format!(
            "gh could not look up the referenced issues: {}",
            describe(&out)
        )),
        Err(reason) => Err(reason),
    }
}

/// Parse a remote URL into GitHub's `owner`/`repo`, if that is what it is.
///
/// Three spellings, which are the three git writes for a GitHub remote:
///
/// * `git@github.com:owner/repo.git` — scp-like, what `git clone` produces for SSH;
/// * `https://github.com/owner/repo(.git)` — with or without the suffix, with or without a
///   `user@` prefix or a port;
/// * `ssh://git@github.com/owner/repo` — the explicit-URL form of the first.
///
/// **The host is compared case-insensitively and must be exactly `github.com`** — not
/// `github.com.evil.example`, not `notgithub.com`, not `mygithub.com`. A suffix or substring test
/// is the classic way to accept a look-alike, and the cost of a false positive is that the client
/// offers to open a pull request on somebody else's host. Any other host returns `None`, which is an
/// answer rather than a failure: a GitLab remote simply has no GitHub section.
#[must_use]
pub fn parse_github_remote(url: &str) -> Option<VcsRemoteResultGithub> {
    let url = url.trim();
    let (host, path) = if let Some((_scheme, rest)) = url.split_once("://") {
        // An explicit URL, `scheme://authority/path`. The host is the authority's last `@`-segment,
        // up to any port; a URL with no slash after the authority still names a host, with no path
        // under it — which the `split_once('/')` below then refuses for want of an owner.
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let host = host.split(':').next().unwrap_or(host);
        (host.to_owned(), path.to_owned())
    } else if let Some((authority, path)) = url.split_once(':') {
        // scp-like: `[user@]host:path`. Recognised by the colon coming before any slash — a URL
        // without a scheme has no `://` at all, and `/local/path:name` is neither.
        if authority.contains('/') {
            return None;
        }
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        (host.to_owned(), path.to_owned())
    } else {
        return None;
    };
    if !host.eq_ignore_ascii_case("github.com") {
        return None;
    }
    let path = path.trim_start_matches('/').trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    Some(VcsRemoteResultGithub {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
    })
}

/// `gh auth status`, then `gh pr list` for one branch — the best-effort half of `vcs.remote`.
///
/// **Never an error, always a reason.** Every failure path returns `Err(sentence)`, which the caller
/// turns into `unavailable`: a card that cannot show pull requests because `gh` is not installed is
/// not a card with a problem. Nothing here authenticates, prompts, or touches the network beyond the
/// one listing — `gh auth status` reads a config file and reports whether a token is present, which
/// is the whole question being asked.
async fn gh_prs(
    program: &std::ffi::OsStr,
    slug: &VcsRemoteResultGithub,
    branch: &str,
) -> Result<Vec<VcsRemoteResultPrsItem>, String> {
    // `gh auth status` and the listing share one deadline rather than having one each: what the
    // card needs is for the pair not to be slow, and two independent budgets would let the pair
    // take twice the time either was chosen for.
    tokio::time::timeout(GH_TIMEOUT, async {
        let auth = gh(program, &["auth", "status"], GH_AUTH_TIMEOUT).await?;
        if !auth.succeeded() {
            return Err("gh is not authenticated on this machine".to_owned());
        }
        let repo = format!("{}/{}", slug.owner, slug.repo);
        let out = gh(
            program,
            &[
                "pr",
                "list",
                "--repo",
                &repo,
                "--head",
                branch,
                "--state",
                "open",
                "--json",
                "number,title,headRefName,url",
                "--limit",
                "20",
            ],
            GH_TIMEOUT,
        )
        .await?;
        if !out.succeeded() {
            return Err(format!(
                "gh could not list pull requests: {}",
                describe(&out)
            ));
        }
        parse_gh_prs(&out.stdout)
    })
    .await
    .unwrap_or_else(|_| Err("gh did not answer in time".to_owned()))
}

/// Run `gh` with a bounded wait, and with the protections a daemon's child needs.
///
/// `gh` is not git, but the entries that matter are the same ones: a prompt is an infinite hang in a
/// service context, so stdin is closed and `GH_PROMPT_DISABLED` is set, and `git`'s own variables
/// must not leak into a program that shells out to git itself.
async fn gh(
    program: &std::ffi::OsStr,
    args: &[&str],
    timeout: Duration,
) -> Result<RunResult, String> {
    use std::process::Stdio;

    let mut command = cadre_process::tokio_command(program);
    command.args(args);
    command.stdin(Stdio::null());
    command.env("GH_PROMPT_DISABLED", "1");
    command.env("GH_NO_UPDATE_NOTIFIER", "1");
    command.env("GIT_TERMINAL_PROMPT", "0");
    command.env("LC_ALL", "C");
    /*
      **Killed on drop, which is what makes the timeout below a bound on the process and not just on
      the wait.** `tokio::time::timeout` drops the future; without this the child is left running and
      reparented, so a `gh` blocked on a network it cannot reach would accumulate one leaked process
      per card opened. `RealGitRunner` deliberately does not do this for `git` (its header says why —
      a `git` killed mid-write is a corrupted object store), but the argument does not carry to a
      read-only `gh` query. (Raised by an independent review.)
    */
    command.kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    match tokio::time::timeout(timeout, command.output()).await {
        Err(_) => Err("gh did not answer in time".to_owned()),
        // `NotFound` is the ordinary case this whole path exists to absorb: `gh` is simply not
        // installed, which is not a defect and must not read like one.
        Ok(Err(err)) => Err(format!("gh is not available on this machine: {err}")),
        Ok(Ok(output)) => Ok(RunResult {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            code: output.status.code().unwrap_or(-1),
        }),
    }
}

/// `gh pr list --json …` into the reply's items.
///
/// `headRefName` is `gh`'s spelling of the branch. A row missing a field, or carrying one of the
/// wrong type, drops **that row** rather than the reply — one malformed entry from a future `gh`
/// must not cost the card every pull request on the branch.
fn parse_gh_prs(stdout: &str) -> Result<Vec<VcsRemoteResultPrsItem>, String> {
    let value: serde_json::Value =
        serde_json::from_str(stdout).map_err(|err| format!("gh's reply was not JSON: {err}"))?;
    let Some(rows) = value.as_array() else {
        return Err("gh's reply was not a list".to_owned());
    };
    Ok(rows
        .iter()
        .filter_map(|row| {
            Some(VcsRemoteResultPrsItem {
                branch: row
                    .get("headRefName")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                number: row.get("number")?.as_i64()?,
                title: row.get("title")?.as_str()?.to_owned(),
                url: web_url(row.get("url")?.as_str()?)?,
            })
        })
        .collect())
}

/// A forge page's address, or `None` for anything the protocol's `ForgeWebUrl` would refuse.
///
/// The client parses `vcs.remote.result` with that schema, and turns these strings into links: a
/// `javascript:` or `file:` value must not reach it, and one that did would fail the whole reply
/// there. So the check is made here too, per row, with the schema's own three rules, each measured
/// the way zod measures it:
///
/// - **a URL** by the WHATWG parser, which is what `new URL()` behind `z.string().url()` is — a
///   hand-rolled check let `https://[invalid` and an out-of-range port through;
/// - **`http://` or `https://`** as a literal prefix of the *raw* string, because the regex reads
///   the raw string, not the parsed one (`HTTPS://x` parses as `https` and still fails the regex);
/// - **at most 2,048** UTF-16 code units, JavaScript's string length, not `char`s: an emoji is one
///   `char` and two units, and counting `char`s let a 2,050-unit string through.
///
/// `gh`'s page URLs pass all three; anything else is dropped rather than risk the whole reply.
fn web_url(raw: &str) -> Option<String> {
    let prefixed = raw.starts_with("https://") || raw.starts_with("http://");
    (prefixed && raw.encode_utf16().count() <= 2048 && url::Url::parse(raw).is_ok())
        .then(|| raw.to_owned())
}

/* ------------------------------------------------------------------ *
 * Tests
 * ------------------------------------------------------------------ */

/// The real-repository fixture, shared with `crate::history`'s gate tests.
///
/// Behind `cfg(test)` and named for it, because it builds a repository on disk and nothing in
/// production has any business doing that. The two modules need the *same* fixture rather than two
/// of them: the gate tests are about who may read a session's checkout, and a fixture that differed
/// from the reading tests' would leave the interesting question — whether a real git answers a real
/// caller — unasked.
#[cfg(test)]
pub(crate) mod tests_support {
    use std::path::{Path, PathBuf};

    /// A directory that removes itself on drop.
    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new(prefix: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "cadred-gitview-{prefix}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).expect("temp dir");
            // Resolved to the spelling git will answer with, for the reason
            // `cadre-vcs/tests/support` records: on macOS the temp dir is `/var/folders/...` and
            // `git rev-parse --show-toplevel` says `/private/var/folders/...`, because `/var` is a
            // symlink. A test comparing the two without this compares unequal on every Mac.
            Self(std::fs::canonicalize(&path).unwrap_or(path))
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Is a real `git` runnable? Asked by every live case, and the answer is a **skip with a printed
    /// line** rather than either a silent pass or a hard failure.
    ///
    /// `cadre-vcs`'s live tests fail loudly instead, and that is right there — they are the only
    /// coverage their parsers have. Here the same parsers are pinned by scripted output, so a
    /// machine with no git loses the integration half and nothing else; CI has git, and a developer
    /// without it should still be able to run the suite.
    pub fn git_available() -> bool {
        cadre_process::command("git")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    }

    /// Run a real `git`, panicking with stderr when it fails.
    pub fn git(cwd: &Path, args: &[&str]) -> String {
        // Git on Windows does not understand extended-length paths with `\\?\` prefix.
        // Strip it before passing to git. See `cadre-shell/src/cwd.rs` for the full reasoning.
        let cwd_str = cadre_fs::paths::strip_verbatim(&cwd.display().to_string());
        let output = cadre_process::command("git")
            .arg("-C")
            .arg(&cwd_str)
            .args(args)
            .output()
            .unwrap_or_else(|error| panic!("could not run git {args:?}: {error}"));
        assert!(
            output.status.success(),
            "git {args:?} failed in {}: {}",
            cwd_str,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// A repository with an identity, two commits, and one modified file.
    ///
    /// `commit.gpgsign` off and a local identity, because a machine with a global signing key or no
    /// identity at all cannot commit, and a fixture that waits for a signing key hangs.
    pub fn repo(name: &str) -> TempDir {
        assert!(git_available(), "these tests require a real `git`");
        let dir = TempDir::new(name);
        git(dir.path(), &["init", "-b", "main"]);
        git(dir.path(), &["config", "user.email", "t@t.t"]);
        git(dir.path(), &["config", "user.name", "Test Author"]);
        git(dir.path(), &["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.path().join("tracked.txt"), "one\n").expect("write");
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "first commit"]);
        std::fs::write(dir.path().join("tracked.txt"), "one\ntwo\n").expect("write");
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "second commit"]);
        dir
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::{git, git_available, repo, TempDir};
    use super::*;
    use cadre_protocol::generated::{VcsDiffCmd, VcsSummaryCmd};
    use std::sync::Arc;

    /* -------------------------------------------------------------- *
     * The parsers, over output a real git produced
     * -------------------------------------------------------------- */

    /// **The measured forms.** Every string here was printed by a real git into this test's own
    /// output once, then frozen: `-z` records, a rename's reversed field order, a binary row, and a
    /// record too short to be one.
    ///
    /// Written against a real git rather than against the documentation because the two disagree
    /// about renames — `git status --porcelain=v1 -z` puts the *new* name first and `git show
    /// --name-status -z` puts the *old* one first — and only one of the two is documented.
    #[test]
    fn the_parsers_read_what_git_actually_prints() {
        let entries =
            parse_status_z(" M f.txt\0R  ren-b.txt\0ren-a.txt\0?? new file.txt\0A  bin.dat\0");
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].status, VcsChangeStatus::Modified);
        assert_eq!(entries[1].status, VcsChangeStatus::Renamed);
        assert_eq!(entries[1].path, "ren-b.txt", "the name the tree has");
        assert_eq!(entries[1].original.as_deref(), Some("ren-a.txt"));
        assert_eq!(entries[2].status, VcsChangeStatus::Untracked);
        assert_eq!(entries[3].status, VcsChangeStatus::Added);
        // A record too short to be one is dropped rather than guessed at.
        assert!(parse_status_z("x\0").is_empty());
        // The unmerged set, which has to agree with `cadre_vcs::git_provider`'s.
        assert_eq!(
            parse_status_z("UU f.txt\0")[0].status,
            VcsChangeStatus::Conflicted
        );
        // `A` before `M`, so added-then-modified answers `added`.
        assert_eq!(
            parse_status_z("AM f.txt\0")[0].status,
            VcsChangeStatus::Added
        );

        let numbers = parse_numstat_z("1\t2\tf.txt\0-\t-\tbin.dat\0");
        assert_eq!(numbers[0].added, Some(1));
        assert_eq!(numbers[0].removed, Some(2));
        assert!(numbers[1].binary, "`-` means binary, and means no counts");
        assert_eq!(numbers[1].added, None);

        // A rename's numstat row is the empty-path shape, with both names after it — old, then new.
        let renamed = parse_numstat_z("0\t0\t\0old.txt\0new.txt\0");
        assert_eq!(renamed.len(), 1);
        assert_eq!(
            renamed[0].path, "new.txt",
            "the new name is the one a diff is about"
        );

        // `git show --name-status -z`: old first, then new — the other order from status.
        let listed = parse_name_status_z("A\0bin.dat\0R100\0old.txt\0new.txt\0");
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].0, "bin.dat");
        assert_eq!(listed[1].0, "new.txt");
        assert_eq!(listed[1].2.as_deref(), Some("old.txt"));
        assert_eq!(listed[1].1, VcsChangeStatus::Renamed);
    }

    /// **The output terminator is one newline, and a path may contain the bytes around it.**
    ///
    /// `git rev-parse --show-toplevel` terminates with `\n` on every platform, so a `\r` before it
    /// belongs to the path — a directory named `root\r` is legal on POSIX and prints back as
    /// `…/root\r\n`. `str::trim` ate it, and so did a later "strip `\r\n`" fix; both corrupt the
    /// root, after which every command runs somewhere else or nowhere. The trailing-space case is a
    /// sibling of this one, which is why the fixture is a *name with whitespace in it* rather than a
    /// hand-written string. (Raised by two successive reviews, as the `trim` version and then as the
    /// `\r\n` version.)
    #[cfg(unix)] // a directory name containing a carriage return is a POSIX fixture
    #[tokio::test]
    async fn a_root_ending_in_a_carriage_return_survives_the_terminator_strip() {
        if !git_available() {
            eprintln!(
                "SKIPPED a_root_ending_in_a_carriage_return_survives_the_terminator_strip: no git"
            );
            return;
        }
        let base = TempDir::new("cr-root");
        let odd = base.path().join("root\r");
        std::fs::create_dir_all(&odd).expect("mkdir");
        git(&odd, &["init", "-b", "main"]);
        git(&odd, &["config", "user.email", "t@t.t"]);
        git(&odd, &["config", "user.name", "Test Author"]);
        git(&odd, &["config", "commit.gpgsign", "false"]);
        std::fs::write(odd.join("f.txt"), "1\n").expect("write");
        git(&odd, &["add", "."]);
        git(&odd, &["commit", "-m", "init"]);

        let summary = summary_of(&odd).await;
        assert_eq!(
            summary.root,
            std::fs::canonicalize(&odd)
                .expect("canonical")
                .display()
                .to_string(),
            "the root is the directory git named, carriage return included"
        );
        assert_eq!(summary.branch, "main");
        assert_eq!(
            summary.repo_name, "root\r",
            "the repository's name is the whole directory name"
        );
    }

    /// **A `\x1f` in a subject or an author is data, not a separator.**
    ///
    /// Both are reachable: a subject may contain anything a person can type, and git accepts the
    /// byte in a `user.name` — reproduced against a real git, `git config user.name "Ada\x1fL"`
    /// commits and `%an` prints it back. The format used to split on `\x1f`, so such an author split
    /// its own field and pushed `Lovelace` into the timestamp's place. Framing on NUL, which an
    /// identity *cannot* hold, is the fix; this pins it with the byte in both reachable fields at
    /// once, because either alone would let a half-fix pass. (Raised by an independent review.)
    #[test]
    fn a_unit_separator_in_a_subject_or_an_author_is_data() {
        let out = format!(
            "aa11{FIELD_SEP}3b2d1cd{FIELD_SEP}subject with\u{1f}in it{FIELD_SEP}Ada\u{1f}Lovelace{FIELD_SEP}2026-09-30T10:00:00+08:00{FIELD_SEP}"
        );
        let (commits, truncated) = parse_log(&out);
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].sha, "aa11");
        assert_eq!(commits[0].short_sha, "3b2d1cd");
        assert_eq!(
            commits[0].author, "Ada\u{1f}Lovelace",
            "a unit separator in the author must stay in the author"
        );
        assert_eq!(commits[0].subject, "subject with\u{1f}in it");
        assert_eq!(
            commits[0].at, "2026-09-30T10:00:00+08:00",
            "the timestamp must not be displaced by a separator upstream of it"
        );
        assert!(!truncated);
    }

    /// **The log's field order**, pinned on distinct values so that a swap of any two is visible.
    ///
    /// Every field in the fixtures above is shaped so a swap would *also* be caught by a shape
    /// check — but only by accident. These are all distinct strings of the same kind, so the one
    /// thing that distinguishes them is their position, which is what this pins.
    #[test]
    fn the_log_fields_arrive_in_the_order_the_format_names() {
        let out = format!(
            "SHA{FIELD_SEP}SHORT{FIELD_SEP}SUBJECT{FIELD_SEP}AUTHOR{FIELD_SEP}WHEN{FIELD_SEP}"
        );
        let (commits, _) = parse_log(&out);
        assert_eq!(commits.len(), 1);
        let commit = &commits[0];
        assert_eq!(
            (
                commit.sha.as_str(),
                commit.short_sha.as_str(),
                commit.subject.as_str(),
                commit.author.as_str(),
                commit.at.as_str()
            ),
            ("SHA", "SHORT", "SUBJECT", "AUTHOR", "WHEN"),
            "`%H %h %s %an %cI`, in that order"
        );

        // A trailing partial record is dropped rather than turned into a commit.
        let torn = format!("{out}ONLY{FIELD_SEP}THREE{FIELD_SEP}FIELDS{FIELD_SEP}");
        assert_eq!(parse_log(&torn).0.len(), 1, "a torn record invents nothing");
    }

    /// One more row than the cap is what makes "there were more" a fact rather than a guess.
    #[test]
    fn the_caps_report_that_they_cut() {
        // Each record written the way `-z` writes it: five fields, every one NUL-terminated.
        let record = |i: usize| {
            format!(
                "{i:040x}{FIELD_SEP}{i:07x}{FIELD_SEP}subject {i}{FIELD_SEP}author{FIELD_SEP}2026-09-30T10:00:00+08:00{FIELD_SEP}"
            )
        };
        let rows: String = (0..=VCS_COMMIT_LIMIT).map(record).collect();
        let (commits, truncated) = parse_log(&rows);
        assert_eq!(commits.len(), VCS_COMMIT_LIMIT);
        assert!(truncated, "21 rows against a 20 cap is a truncation");
        assert_eq!(
            commits[0].subject, "subject 0",
            "newest first is git's order, kept"
        );

        // Exactly the cap is not a truncation.
        let rows: String = (0..VCS_COMMIT_LIMIT).map(record).collect();
        assert!(!parse_log(&rows).1);
    }

    /// **The patch budget is spent across files, not just on the first one over it.**
    ///
    /// An earlier version cut the file that crossed the limit and then `break`, leaving every later
    /// file's patch whole — so a fifty-file commit returned the cap *plus* the tail. This is the
    /// case that proves the budget holds for the whole reply: three files, each larger than a
    /// third of it, with the total checked rather than any one patch. (Raised by an independent
    /// review; the single-file case below could not have caught it.)
    #[test]
    fn the_patch_cap_holds_across_every_file() {
        let file = |name: &str, patch: String| VcsDiffFile {
            added: None,
            binary: None,
            old_path: None,
            patch,
            path: name.to_owned(),
            removed: None,
            status: VcsChangeStatus::Modified,
        };
        let big = || "x".repeat(VCS_DIFF_PATCH_LIMIT / 2);
        let (files, truncated, omitted) = cap_patch(
            vec![
                file("a.txt", big()),
                file("b.txt", big()),
                file("c.txt", big()),
                // **A fourth, and it is what makes this test able to fail.** With three files of
                // exactly half the budget the first cut lands on the *last* one, so restoring the
                // historical "cut and stop" bug changes nothing and this test passed either way.
                // With a fourth, the bug leaves `d`'s patch intact and the total over budget.
                file("d.txt", big()),
            ],
            VCS_DIFF_PATCH_LIMIT,
        );
        assert!(truncated);
        // **The arithmetic, spelled out.** Four files of exactly `LIMIT / 2` against a budget of
        // `LIMIT`: `a` consumes half, `b` fits the remaining half *exactly* and is kept whole, and
        // `c` and `d` find no room. So two are affected — and `b`'s exact fit is the off-by-one
        // this test exists to notice rather than to enshrine.
        assert_eq!(
            omitted, 2,
            "c is cut and d is emptied; a `break` after the first cut leaves d whole"
        );
        assert_eq!(files.len(), 4, "every file keeps its row");
        let total: usize = files.iter().map(|f| f.patch.len()).sum();
        assert!(
            total <= VCS_DIFF_PATCH_LIMIT,
            "the whole reply must fit the budget, not only the first file over it: {total}"
        );
        assert_eq!(
            total, VCS_DIFF_PATCH_LIMIT,
            "and it must be used, not abandoned"
        );
        assert_eq!(
            files[2].patch, "",
            "a file past the budget carries no patch"
        );
        assert_eq!(files[2].path, "c.txt", "…but keeps its metadata");
        assert_eq!(files[3].patch, "", "and so does the one after it");
    }

    /// The patch cap cuts on a character boundary, and says so. A cut inside a multi-byte character
    /// would make the whole reply unserialisable, which is worse than a short patch.
    #[test]
    fn the_patch_cap_cuts_on_a_character_boundary() {
        let file = |patch: String| VcsDiffFile {
            added: None,
            binary: None,
            old_path: None,
            patch,
            path: "f.txt".to_owned(),
            removed: None,
            status: VcsChangeStatus::Modified,
        };
        // Under the cap: untouched, nothing truncated, nothing omitted.
        let (files, truncated, omitted) =
            cap_patch(vec![file("small".to_owned())], VCS_DIFF_PATCH_LIMIT);
        assert_eq!(files[0].patch, "small");
        assert!(!truncated);
        assert_eq!(omitted, 0, "an absent count means nothing was lost");

        // Over it, in multi-byte characters, with an **odd** budget: `é` is two bytes, so an even
        // budget already lands on a boundary and the adjustment can be deleted without this failing.
        // An odd one puts the naive cut one byte *inside* a character, which is the case that would
        // emit an unserialisable string.
        let odd_budget = VCS_DIFF_PATCH_LIMIT - 1;
        let wide = "é".repeat(VCS_DIFF_PATCH_LIMIT);
        let (files, truncated, omitted) = cap_patch(vec![file(wide)], odd_budget);
        assert!(truncated);
        assert_eq!(omitted, 1);
        assert!(files[0].patch.len() <= odd_budget);
        assert!(
            files[0].patch.is_char_boundary(files[0].patch.len()),
            "the cut must not land inside a character"
        );
        assert!(files[0].patch.chars().all(|c| c == 'é'));
    }

    /* -------------------------------------------------------------- *
     * A real repository
     * -------------------------------------------------------------- */

    /// The fixture plus the working-tree state the summary cases want: a modified tracked file and
    /// an untracked one.
    fn dirty_repo(name: &str) -> TempDir {
        let dir = super::tests_support::repo(name);
        std::fs::write(dir.path().join("tracked.txt"), "one\ntwo\nthree\n").expect("write");
        std::fs::write(dir.path().join("fresh.txt"), "new\n").expect("write");
        dir
    }

    fn summary_cmd() -> VcsSummaryCmd {
        VcsSummaryCmd {
            request_id: "r1".to_owned(),
            session_id: "s1".to_owned(),
            r#type: VcsSummaryCmd::TYPE.to_owned(),
        }
    }

    fn diff_cmd(target: &str) -> VcsDiffCmd {
        VcsDiffCmd {
            file_offset: None,
            max_bytes: None,
            request_id: "r1".to_owned(),
            session_id: "s1".to_owned(),
            target: target.to_owned(),
            r#type: VcsDiffCmd::TYPE.to_owned(),
        }
    }

    async fn summary_of(dir: &Path) -> VcsRepoSummary {
        let view = GitView::new();
        let result = view
            .summary(&summary_cmd(), Some(dir.display().to_string()))
            .await;
        assert!(result.error.is_none(), "{result:?}");
        result.repo.expect("a repository was asked about")
    }

    async fn diff_of(dir: &Path, target: &str) -> VcsDiffResult {
        GitView::new()
            .diff(&diff_cmd(target), Some(dir.display().to_string()))
            .await
    }

    #[tokio::test]
    async fn changes_scopes_compare_the_right_git_trees() {
        if !git_available() {
            return;
        }
        let dir = repo("changes-scopes");
        let root = dir.path();
        std::fs::write(root.join("tracked.txt"), "on main\n").unwrap();
        git(root, &["add", "tracked.txt"]);
        git(root, &["commit", "-m", "main change"]);
        git(root, &["switch", "-c", "review/topic"]);
        std::fs::write(root.join("tracked.txt"), "on branch\n").unwrap();
        git(root, &["add", "tracked.txt"]);
        git(root, &["commit", "-m", "branch change"]);
        std::fs::write(root.join("tracked.txt"), "in index\n").unwrap();
        git(root, &["add", "tracked.txt"]);
        std::fs::write(root.join("tracked.txt"), "in checkout\n").unwrap();
        std::fs::write(root.join("new.txt"), "untracked\n").unwrap();
        let summary = summary_of(root).await;
        assert_eq!(summary.comparison_base.as_deref(), Some("refs/heads/main"));
        assert!(summary
            .comparison_refs
            .unwrap()
            .contains(&"refs/heads/review/topic".to_owned()));

        for (target, before, after, untracked) in [
            ("uncommitted:", "on branch", "in checkout", true),
            ("unstaged:", "in index", "in checkout", true),
            ("staged:", "on branch", "in index", false),
            (
                "branch:refs/heads/main:refs/heads/review/topic",
                "on main",
                "on branch",
                false,
            ),
        ] {
            let result = diff_of(root, target).await;
            assert!(result.error.is_none(), "{target}: {result:?}");
            let file = result
                .files
                .iter()
                .find(|file| file.path == "tracked.txt")
                .unwrap();
            assert!(
                file.patch.contains(&format!("-{before}")),
                "{target}: {}",
                file.patch
            );
            assert!(
                file.patch.contains(&format!("+{after}")),
                "{target}: {}",
                file.patch
            );
            assert_eq!((file.added, file.removed), (Some(1), Some(1)));
            assert_eq!(
                result
                    .files
                    .iter()
                    .any(|file| file.path == "new.txt" && file.patch.contains("+untracked")),
                untracked
            );
        }
        assert_eq!(
            git(root, &["branch", "--show-current"]).trim(),
            "review/topic"
        );
    }

    #[test]
    fn comparison_targets_accept_only_branch_refs_or_head() {
        assert!(parse_target("branch:refs/remotes/origin/main:HEAD").is_ok());
        for raw in [
            "branch:main:HEAD",
            "branch:refs/heads/main~1:HEAD",
            "branch:refs/tags/v1:HEAD",
            "branch:refs/heads/main:refs/heads/a:b",
            "staged:some/path",
        ] {
            assert!(parse_target(raw).is_err(), "{raw}");
        }
    }

    #[tokio::test]
    async fn a_cached_removal_that_left_the_file_has_no_duplicate_row() {
        if !git_available() {
            return;
        }
        let dir = repo("removed-from-index");
        git(dir.path(), &["rm", "--cached", "tracked.txt"]);
        let all = diff_of(dir.path(), "uncommitted:").await;
        assert!(all.error.is_none(), "{all:?}");
        assert_eq!(all.files.len(), 1);
        assert_eq!(all.files[0].status, VcsChangeStatus::Deleted);
        assert_eq!(all.truncated, Some(true));
        let unstaged = diff_of(dir.path(), "unstaged:").await;
        assert_eq!(unstaged.files.len(), 1);
        assert_eq!(unstaged.files[0].status, VcsChangeStatus::Untracked);
    }

    /// {@link diff_of} with a caller-declared byte budget — the plugin bridge's case.
    async fn diff_within(dir: &Path, target: &str, max_bytes: i64) -> VcsDiffResult {
        GitView::new()
            .diff(
                &VcsDiffCmd {
                    max_bytes: Some(max_bytes),
                    ..diff_cmd(target)
                },
                Some(dir.display().to_string()),
            )
            .await
    }

    /// **The plugin bridge's case, end to end against a real repository.** A budget far below the
    /// daemon's default must actually clamp the reply, and the reply must say so.
    ///
    /// `vcs.diff` is read by two transports whose ceilings are an order of magnitude apart: the
    /// desktop client renders up to `VCS_DIFF_PATCH_LIMIT` (512 KiB), and a plugin reads through the
    /// bridge, whose result bound is 64 KiB and a hard refusal rather than a chunk. Before the budget
    /// was a field, a plugin asking for a large file got a full-size reply that crossed the relay and
    /// was then thrown away by the bridge — a round trip for an answer that could not be delivered.
    #[tokio::test]
    async fn a_smaller_budget_clamps_the_reply_and_says_so() {
        if !git_available() {
            eprintln!("SKIPPED a_smaller_budget_clamps_the_reply_and_says_so: no git");
            return;
        }
        let dir = dirty_repo("budget");
        // A file whose diff is comfortably larger than the budget below, so the clamp has to bite.
        let big: String = (0..400).map(|n| format!("line {n}\n")).collect();
        std::fs::write(dir.path().join("big.txt"), &big).expect("write");

        // Generous: the whole patch, nothing cut.
        let roomy = diff_within(dir.path(), "worktree:big.txt", VCS_DIFF_PATCH_LIMIT as i64).await;
        assert!(roomy.error.is_none(), "{roomy:?}");
        assert_eq!(roomy.files.len(), 1);
        assert!(
            !roomy.files[0].patch.is_empty(),
            "a roomy budget returns the patch"
        );
        assert_eq!(
            roomy.truncated, None,
            "nothing was cut, so nothing is claimed"
        );
        assert_eq!(
            roomy.patch_truncated_files, None,
            "…and no patch was dropped"
        );

        // Tight: a budget a plugin would ask for. The reply is clamped, flagged, and counted.
        let tight = diff_within(dir.path(), "worktree:big.txt", 512).await;
        assert!(tight.error.is_none(), "{tight:?}");
        assert_eq!(
            tight.files.len(),
            1,
            "the file keeps its row and its metadata"
        );
        assert!(
            tight.files[0].patch.len() <= 512,
            "the patch must fit the budget it was given: {}",
            tight.files[0].patch.len()
        );
        assert_eq!(
            tight.truncated,
            Some(true),
            "a caller must be told it was cut"
        );
        assert_eq!(
            tight.patch_truncated_files,
            Some(1),
            "and how many files lost their patch"
        );
        // The metadata survives the cut, which is what lets a caller still draw the file list.
        assert_eq!(tight.files[0].path, "big.txt");
        assert_eq!(tight.files[0].status, VcsChangeStatus::Untracked);
    }

    /// **A budget cannot be inflated past the ceiling, and a zero cannot become a zero-byte reply.**
    /// The schema clamps the field, but the daemon is the last line of defence for a caller that
    /// sends one anyway — and `cap_patch` with a budget of 0 would return every file patched with
    /// nothing, which reads as "this file did not change" rather than "you asked for no bytes".
    #[tokio::test]
    async fn a_negative_or_zero_budget_is_floored_rather_than_honoured() {
        if !git_available() {
            eprintln!("SKIPPED a_negative_or_zero_budget_is_floored_rather_than_honoured: no git");
            return;
        }
        let dir = dirty_repo("budget-floor");
        for absurd in [0i64, -1, i64::MIN] {
            let result = diff_within(dir.path(), "worktree:tracked.txt", absurd).await;
            assert!(
                result.error.is_none(),
                "a nonsense budget is floored, not refused: {result:?}"
            );
            // One byte is the floor, so the patch is at most one byte — never the whole file, and
            // never a reply that claims a changed file carries no patch at all.
            assert!(
                result.files[0].patch.len() <= 1,
                "budget {absurd} produced {} bytes",
                result.files[0].patch.len()
            );
        }

        // **And the upper end, which is the half the daemon owns rather than the schema.** The
        // generated Rust type has no range on `max_bytes`, so a caller sending a budget above the
        // ceiling is clamped here or nowhere — the schema that would have refused it is the
        // client's copy, not the daemon's decoder.
        //
        // **This asserts against a file larger than the ceiling, and that is the whole test.** A
        // first version used the small fixture and a budget of `i64::MAX`, which passed whether or
        // not the clamp existed: the patch was ~137 bytes either way, so the assertion compared two
        // numbers that were both under the ceiling and could not fail. A test for "an oversized
        // budget is refused" has to hand the code something that *would* exceed it.
        let ceiling_dir = dirty_repo("budget-ceiling");
        // ~600 KiB of added lines, comfortably past the 512 KiB budget, so "was it clamped?" is a
        // question the answer can actually be wrong about.
        let filler: String = (0..60_000).map(|n| format!("line {n}\n")).collect();
        std::fs::write(ceiling_dir.path().join("huge.txt"), &filler).expect("write");

        let over = diff_within(ceiling_dir.path(), "worktree:huge.txt", i64::MAX).await;
        assert!(over.error.is_none(), "{over:?}");
        let total: usize = over.files.iter().map(|f| f.patch.len()).sum();
        assert!(
            total <= VCS_DIFF_PATCH_LIMIT,
            "an over-ceiling budget must be clamped to the ceiling, not honoured: {total}"
        );
        // And it says so, because a caller that asked for everything and got the ceiling needs to
        // know the difference between "that is all there is" and "there is more".
        assert_eq!(over.truncated, Some(true), "the clamp must be reported");
    }

    /// {@link diff_within} for a commit, with a file offset — the paging case.
    async fn diff_page(dir: &Path, target: &str, offset: i64) -> VcsDiffResult {
        GitView::new()
            .diff(
                &VcsDiffCmd {
                    file_offset: Some(offset),
                    ..diff_cmd(target)
                },
                Some(dir.display().to_string()),
            )
            .await
    }

    /// **The continuation, end to end.** A commit with more files than the cap can be paged, and
    /// the two pages together are the whole commit.
    ///
    /// This is what the reply's `truncated` flag used to promise without providing: the doc said a
    /// caller should "narrow the target", which for a commit is impossible — `target` addresses a
    /// commit as a whole, so asking again returned the same first page, and the missing files were
    /// reachable only by someone who already knew their paths. An independent review raised it as a
    /// promise the contract could not keep, which it was.
    #[tokio::test]
    async fn a_commit_with_more_files_than_the_cap_can_be_paged() {
        if !git_available() {
            eprintln!("SKIPPED a_commit_with_more_files_than_the_cap_can_be_paged: no git");
            return;
        }
        // A commit touching more files than `VCS_DIFF_FILE_LIMIT`, so the first page is genuinely
        // cut rather than merely long.
        let dir = repo("paging");
        for n in 0..(VCS_DIFF_FILE_LIMIT + 5) {
            std::fs::write(dir.path().join(format!("f{n:03}.txt")), format!("{n}\n"))
                .expect("write");
        }
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "many files"]);
        let sha = git(dir.path(), &["rev-parse", "--short", "HEAD"]);
        let sha = sha.trim();
        let target = format!("commit:{sha}");

        let first = diff_page(dir.path(), &target, 0).await;
        assert!(first.error.is_none(), "{first:?}");
        let total = first.total_files.expect("the total is reported") as usize;
        assert_eq!(
            total,
            VCS_DIFF_FILE_LIMIT + 5,
            "every file the commit touched is counted, not only the ones returned"
        );
        assert_eq!(first.files.len(), VCS_DIFF_FILE_LIMIT);
        assert_eq!(first.truncated, Some(true), "there is more, and it says so");

        // The offset skips files rather than re-reading them, and the second page is the rest.
        let second = diff_page(dir.path(), &target, VCS_DIFF_FILE_LIMIT as i64).await;
        assert_eq!(second.files.len(), 5);
        assert_eq!(second.total_files, Some(total as i64));
        // A short page means the end: the caller stops on `files.len() < the cap`, or on the
        // offsets adding up to the total.
        assert_eq!(second.truncated, None, "the last page is not truncated");

        // **The two pages are disjoint and together are the whole commit** — the property that
        // makes an offset a continuation rather than a second look at the same files.
        let first_paths: Vec<&str> = first.files.iter().map(|f| f.path.as_str()).collect();
        let second_paths: Vec<&str> = second.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(first_paths.len() + second_paths.len(), total);
        for path in &second_paths {
            assert!(!first_paths.contains(path), "{path} appears on both pages");
        }
    }

    /// An offset past the end is an empty page, not an error — the caller has simply finished.
    #[tokio::test]
    async fn an_offset_past_the_end_is_an_empty_page() {
        if !git_available() {
            eprintln!("SKIPPED an_offset_past_the_end_is_an_empty_page: no git");
            return;
        }
        let dir = repo("paging-past");
        let sha = git(dir.path(), &["rev-parse", "--short", "HEAD"]);
        let target = format!("commit:{}", sha.trim());
        let result = diff_page(dir.path(), &target, 10_000).await;
        assert!(result.error.is_none(), "{result:?}");
        assert!(result.files.is_empty(), "nothing left to read");
        assert_eq!(result.truncated, None, "an empty page is not a cut page");
        assert_eq!(result.total_files, Some(1), "the total is still reported");
        // **A worktree target ignores the offset rather than refusing it**, which is the documented
        // behaviour: a caller that sends one asked about a real file, and a field that does not
        // apply is not a wrong path.
        let one_file = diff_page(dir.path(), "worktree:tracked.txt", 5).await;
        assert!(one_file.error.is_none(), "{one_file:?}");
        assert_eq!(
            one_file.files.len(),
            1,
            "a worktree target is one file, offset or not"
        );
    }

    fn remote_cmd() -> VcsRemoteCmd {
        VcsRemoteCmd {
            request_id: "r1".to_owned(),
            session_id: "s1".to_owned(),
            r#type: VcsRemoteCmd::TYPE.to_owned(),
        }
    }

    /// **The whole read**: branch, both commits newest first with their subjects and authors, and
    /// the two changes with the right statuses and counts.
    #[tokio::test]
    async fn a_repository_reports_its_branch_its_commits_and_its_changes() {
        if !git_available() {
            eprintln!(
                "SKIPPED a_repository_reports_its_branch_its_commits_and_its_changes: no git"
            );
            return;
        }
        let dir = dirty_repo("summary");
        let summary = summary_of(dir.path()).await;
        assert_eq!(summary.branch, "main");
        assert_eq!(summary.detached_sha, None);
        assert!(!summary.is_worktree, "the main checkout is not a worktree");
        assert_eq!(summary.main_root, None);
        assert_eq!(summary.upstream, None, "no remote, so no upstream");
        assert_eq!(
            summary.ahead, None,
            "no upstream, so nothing to be ahead of"
        );
        assert_eq!(
            summary.repo_name,
            dir.path().file_name().unwrap().to_string_lossy()
        );

        assert_eq!(summary.commits.len(), 2);
        assert_eq!(summary.commits[0].subject, "second commit", "newest first");
        assert_eq!(summary.commits[1].subject, "first commit");
        assert_eq!(summary.commits[0].author, "Test Author");
        assert!(
            summary.commits[0]
                .sha
                .starts_with(&summary.commits[0].short_sha),
            "the short sha is a prefix of the full one"
        );
        assert!(!summary.commits_truncated.unwrap_or(false));

        let change = |path: &str| {
            summary
                .changes
                .iter()
                .find(|change| change.path == path)
                .unwrap_or_else(|| panic!("{path} missing from {:?}", summary.changes))
        };
        let tracked = change("tracked.txt");
        assert_eq!(tracked.status, VcsChangeStatus::Modified);
        assert_eq!(tracked.added, Some(1), "one line added against HEAD");
        assert_eq!(tracked.removed, Some(0));
        let fresh = change("fresh.txt");
        assert_eq!(fresh.status, VcsChangeStatus::Untracked);
        assert_eq!(fresh.added, None, "an untracked file has no line counts");
        assert_eq!(fresh.removed, None);
    }

    /// A linked worktree names the repository it was cut from, not itself.
    #[tokio::test]
    async fn a_linked_worktree_reports_its_main_checkout() {
        if !git_available() {
            eprintln!("SKIPPED a_linked_worktree_reports_its_main_checkout: no git");
            return;
        }
        let dir = TempDir::new("worktree");
        let main = dir.path().join("main checkout");
        std::fs::create_dir_all(&main).expect("mkdir");
        git(&main, &["init", "-b", "main"]);
        git(&main, &["config", "user.email", "t@t.t"]);
        git(&main, &["config", "user.name", "Test Author"]);
        git(&main, &["config", "commit.gpgsign", "false"]);
        std::fs::write(main.join("f.txt"), "1\n").expect("write");
        git(&main, &["add", "."]);
        git(&main, &["commit", "-m", "init"]);
        // *Outside* the repository directory, which is the case no path heuristic can name and the
        // one #914 exists for.
        let linked = dir.path().join("linked");
        // Strip the `\\?\` prefix on Windows before passing to git.
        let linked_str = cadre_fs::paths::strip_verbatim(&linked.display().to_string());
        git(&main, &["worktree", "add", "-b", "feat/x", &linked_str]);
        git(&linked, &["commit", "--allow-empty", "-m", "chat commit"]);
        let oid = git(&linked, &["rev-parse", "HEAD"]);
        std::fs::write(linked.join("linked.txt"), "linked only").expect("write");
        std::fs::write(main.join("main.txt"), "main only").expect("write");
        let evidence = vec![oid[..9].to_string(), oid.trim().to_string()];
        let (commits, complete) = GitView::new().session_commits(&main, &evidence).await;
        assert!(complete);
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].subject, "chat commit");
        let (missing, complete) = GitView::new()
            .session_commits(&main, &["000000000000".into()])
            .await;
        assert!(missing.is_empty() && !complete);

        let summary = summary_of(&linked).await;
        assert_eq!(
            summary
                .changes
                .iter()
                .map(|change| change.path.as_str())
                .collect::<Vec<_>>(),
            ["linked.txt"]
        );
        assert!(
            summary.is_worktree,
            "a `git worktree add` checkout is a worktree"
        );
        assert_eq!(summary.branch, "feat/x");
        // Compared without the `\\?\` the fixture's own temp path carries on Windows: git reports
        // the plain spelling of the same directory, which is the one a client should be shown.
        assert_eq!(
            summary
                .main_root
                .as_deref()
                .map(cadre_fs::paths::strip_verbatim),
            Some(cadre_fs::paths::strip_verbatim(&main.display().to_string())),
            "the main checkout, not the worktree's own root"
        );
        assert_eq!(
            summary.repo_name, "main checkout",
            "the repository's name comes from the main checkout"
        );
        // As **strings**, because the wire value is what a client compares (#1189): git prints a
        // Windows root with `/`, and `root` must come back in the same spelling as `mainRoot`.
        assert_eq!(summary.root, linked_str);
    }

    /// `native_spelling` is the identity on what git prints on POSIX, and re-joins with `\` on
    /// Windows -- where `--show-toplevel` says `C:/work/repo` (#1189).
    #[test]
    fn a_root_comes_back_in_the_platforms_own_spelling() {
        #[cfg(not(windows))]
        {
            assert_eq!(native_spelling("/work/repo"), "/work/repo");
            assert_eq!(native_spelling("/work/my repo "), "/work/my repo ");
            assert_eq!(native_spelling("/"), "/");
            // Identity, not normalisation: POSIX lets a leading `//` mean something of its own, and
            // a name may end in `\r` (see `strip_terminator`).
            assert_eq!(native_spelling("//net/repo"), "//net/repo");
            assert_eq!(native_spelling("/work/root\r"), "/work/root\r");
        }
        #[cfg(windows)]
        {
            assert_eq!(native_spelling("C:/work/repo"), r"C:\work\repo");
            assert_eq!(native_spelling(r"C:\work\repo"), r"C:\work\repo");
            assert_eq!(
                native_spelling("//server/share/repo"),
                r"\\server\share\repo"
            );
        }
    }

    /// A detached HEAD answers `""` for the branch and names the sha instead.
    #[tokio::test]
    async fn a_detached_checkout_reports_a_sha_not_a_branch() {
        if !git_available() {
            eprintln!("SKIPPED a_detached_checkout_reports_a_sha_not_a_branch: no git");
            return;
        }
        let dir = repo("detached");
        let sha = git(dir.path(), &["rev-parse", "--short", "HEAD"]);
        git(dir.path(), &["checkout", "--detach", "HEAD"]);

        let summary = summary_of(dir.path()).await;
        assert_eq!(summary.branch, "", "not on a branch");
        assert_eq!(summary.detached_sha.as_deref(), Some(sha.trim()));
    }

    /// A directory that is not a repository is **an answer**, not an error.
    #[tokio::test]
    async fn a_plain_directory_answers_not_a_repo() {
        if !git_available() {
            eprintln!("SKIPPED a_plain_directory_answers_not_a_repo: no git");
            return;
        }
        // Created rather than reusing the temp root, which on a developer's machine may well be
        // inside a repository.
        let plain = TempDir::new("plain");
        let view = GitView::new();
        let result = view
            .summary(&summary_cmd(), Some(plain.path().display().to_string()))
            .await;
        assert_eq!(result.not_repo, Some(true));
        assert!(
            result.error.is_none(),
            "not-a-repo is not a failure: {result:?}"
        );
        assert!(result.repo.is_none());

        // A directory that does not exist is the same answer, for the stated reason.
        let gone = plain.path().join("gone");
        let result = view
            .summary(&summary_cmd(), Some(gone.display().to_string()))
            .await;
        assert_eq!(result.not_repo, Some(true));
        assert!(result.error.is_none(), "{result:?}");
    }

    /// Every failure is **answered**: a missing session, and a failed git, both come back as a
    /// reply carrying `requestId`/`sessionId` rather than as silence.
    #[tokio::test]
    async fn a_failure_is_answered_and_echoes_the_request() {
        let view = GitView::new();
        let result = view.summary(&summary_cmd(), None).await;
        assert!(result.error.is_some(), "{result:?}");
        assert_eq!(result.request_id, "r1");
        assert_eq!(result.session_id, "s1");

        let result = view.diff(&diff_cmd("worktree:a.txt"), None).await;
        assert!(result.error.is_some(), "{result:?}");
        assert_eq!(result.request_id, "r1");
        assert_eq!(result.session_id, "s1");
        assert_eq!(result.target, "worktree:a.txt", "the target is echoed back");

        let remote = view.remote(&remote_cmd(), None).await;
        assert!(remote.error.is_some(), "{remote:?}");
        assert_eq!(remote.request_id, "r1");
    }

    /* -------------------------------------------------------------- *
     * Divergence, against a real upstream
     * -------------------------------------------------------------- */

    /// **`ahead` and `behind` in the right direction**, on a repository where they differ.
    ///
    /// `git rev-list --left-right --count A...HEAD` prints the upstream side first, which is the
    /// easiest thing about the command to get backwards, and a swap is *silent*: a branch three
    /// commits ahead renders "↓3". A test that only asserted the fields were present — which is
    /// all the suite had — passed with the two swapped; this was found by mutating
    /// [`parse_counts`] and watching every existing case stay green. Each step here has the two
    /// numbers differ, so a swap in either the parse or the mapping goes red. (Raised by the
    /// client session's falsification.)
    #[tokio::test]
    async fn ahead_and_behind_point_the_right_way() {
        if !git_available() {
            eprintln!("SKIPPED ahead_and_behind_point_the_right_way: no git");
            return;
        }
        let root = TempDir::new("divergence");
        // A bare "remote", and a local clone that tracks it.
        let remote = root.path().join("remote.git");
        // Strip the `\\?\` prefix on Windows before passing to git.
        let remote_str = cadre_fs::paths::strip_verbatim(&remote.display().to_string());
        git(root.path(), &["init", "--bare", "-b", "main", &remote_str]);
        let local = root.path().join("local");
        let local_str = cadre_fs::paths::strip_verbatim(&local.display().to_string());
        git(root.path(), &["clone", &remote_str, &local_str]);
        for (key, value) in [
            ("user.email", "t@t.t"),
            ("user.name", "Test Author"),
            ("commit.gpgsign", "false"),
        ] {
            git(&local, &["config", key, value]);
        }
        std::fs::write(local.join("f.txt"), "1\n").expect("write");
        git(&local, &["add", "."]);
        git(&local, &["commit", "-m", "base"]);
        git(&local, &["push", "-u", "origin", "main"]);

        // A second clone stands in for somebody else pushing to the same remote.
        let other = root.path().join("other");
        let other_str = cadre_fs::paths::strip_verbatim(&other.display().to_string());
        git(root.path(), &["clone", &remote_str, &other_str]);
        for (key, value) in [
            ("user.email", "o@o.o"),
            ("user.name", "Other"),
            ("commit.gpgsign", "false"),
        ] {
            git(&other, &["config", key, value]);
        }

        // 1. One local commit, not pushed: ahead 1, behind 0.
        std::fs::write(local.join("local.txt"), "l\n").expect("write");
        git(&local, &["add", "."]);
        git(&local, &["commit", "-m", "local only"]);
        let summary = summary_of(&local).await;
        assert_eq!(summary.upstream.as_deref(), Some("origin/main"));
        assert_eq!(
            (summary.ahead, summary.behind),
            (Some(1), Some(0)),
            "one unpushed local commit is ahead, not behind"
        );

        // 2. Push it, then the *other* clone pushes one; fetch without merging: ahead 0, behind 1.
        git(&local, &["push"]);
        std::fs::write(other.join("remote.txt"), "r\n").expect("write");
        git(&other, &["pull", "--ff-only"]);
        git(&other, &["add", "."]);
        git(&other, &["commit", "-m", "remote only"]);
        git(&other, &["push"]);
        git(&local, &["fetch"]);
        let summary = summary_of(&local).await;
        assert_eq!(
            (summary.ahead, summary.behind),
            (Some(0), Some(1)),
            "one unfetched-into-HEAD remote commit is behind, not ahead"
        );

        // 3. Diverge: one commit on each side. Different counts again, so no symmetric pass.
        std::fs::write(local.join("local2.txt"), "l2\n").expect("write");
        git(&local, &["add", "."]);
        git(&local, &["commit", "-m", "local again"]);
        std::fs::write(local.join("local3.txt"), "l3\n").expect("write");
        git(&local, &["add", "."]);
        git(&local, &["commit", "-m", "and again"]);
        let summary = summary_of(&local).await;
        assert_eq!(
            (summary.ahead, summary.behind),
            (Some(2), Some(1)),
            "two local commits against one remote one"
        );
    }

    /* -------------------------------------------------------------- *
     * Counts against HEAD, and literal paths
     * -------------------------------------------------------------- */

    /// **Counts are against `HEAD`**, not the sum of the staged and unstaged diffs.
    ///
    /// Replace a line, stage it, then put the original back: each of `git diff` and `git diff
    /// --cached` reports one line added and one removed, and summing them reported two and two for
    /// a file with no net change at all. Against `HEAD` the same state is clean. Reproduced against
    /// a real git before the fix. (Raised by an independent review.)
    #[tokio::test]
    async fn counts_are_against_head_not_a_sum_of_two_diffs() {
        if !git_available() {
            eprintln!("SKIPPED counts_are_against_head_not_a_sum_of_two_diffs: no git");
            return;
        }
        let dir = repo("net-counts");
        // `tracked.txt` is "one\ntwo\n" at HEAD. Stage a replacement of the second line…
        std::fs::write(dir.path().join("tracked.txt"), "one\nTWO\n").expect("write");
        git(dir.path(), &["add", "tracked.txt"]);
        // …and restore the working tree to HEAD's content, leaving the index dirty.
        std::fs::write(dir.path().join("tracked.txt"), "one\ntwo\n").expect("write");

        let summary = summary_of(dir.path()).await;
        let change = summary
            .changes
            .iter()
            .find(|c| c.path == "tracked.txt")
            .expect("`git status` still lists it: the index differs from both sides");
        assert_eq!(
            (change.added, change.removed),
            (Some(0), Some(0)),
            "no net change against HEAD, whatever the index says — and zero, not absent: {change:?}"
        );
        // And a real one-line edit on top still counts once, not twice.
        std::fs::write(dir.path().join("tracked.txt"), "one\ntwo\nthree\n").expect("write");
        let summary = summary_of(dir.path()).await;
        let change = summary
            .changes
            .iter()
            .find(|c| c.path == "tracked.txt")
            .expect("a real edit is listed");
        assert_eq!(
            (change.added, change.removed),
            (Some(1), Some(0)),
            "one line added against HEAD: {change:?}"
        );
    }

    /// A repository with **no commits** still answers: `HEAD` names nothing, so the counts come from
    /// the index alone rather than the summary failing.
    #[tokio::test]
    async fn an_unborn_head_still_answers() {
        if !git_available() {
            eprintln!("SKIPPED an_unborn_head_still_answers: no git");
            return;
        }
        let dir = TempDir::new("unborn");
        git(dir.path(), &["init", "-b", "main"]);
        std::fs::write(dir.path().join("staged.txt"), "a\nb\n").expect("write");
        git(dir.path(), &["add", "staged.txt"]);

        let result = GitView::new()
            .summary(&summary_cmd(), Some(dir.path().display().to_string()))
            .await;
        assert!(
            result.error.is_none(),
            "an unborn HEAD is not a failure: {result:?}"
        );
        let summary = result.repo.expect("still a repository");
        assert!(summary.commits.is_empty(), "no commits yet");
        let staged = summary
            .changes
            .iter()
            .find(|c| c.path == "staged.txt")
            .expect("the staged file is listed");
        assert_eq!(staged.status, VcsChangeStatus::Added);
        assert_eq!(staged.added, Some(2), "counted from the index: {staged:?}");

        // **The working tree counts too.** `--cached` alone would say two here, because a line
        // added *after* the file was staged is invisible to it; the comparison must be against the
        // empty tree with the working tree included, which is what `git diff HEAD` means and what
        // this substitutes for. (Raised by a second review.)
        std::fs::write(dir.path().join("staged.txt"), "a\nb\nc\n").expect("write");
        let result = GitView::new()
            .summary(&summary_cmd(), Some(dir.path().display().to_string()))
            .await;
        let summary = result.repo.expect("still a repository");
        let staged = summary
            .changes
            .iter()
            .find(|c| c.path == "staged.txt")
            .expect("the staged file is listed");
        assert_eq!(
            staged.added,
            Some(3),
            "the unstaged third line is part of the answer: {staged:?}"
        );
    }

    /// **An empty commit subject is a field, not a separator to be discarded.**
    ///
    /// `git commit --allow-empty-message` produces one and history really contains them. A parser
    /// that dropped empty fields would delete the subject *and* shift every field after it into the
    /// wrong slot — and every record after that, since the groups shift by one. (Raised by a second
    /// review; the commit is made against a real git here.)
    #[tokio::test]
    async fn an_empty_commit_subject_does_not_shift_the_fields() {
        if !git_available() {
            eprintln!("SKIPPED an_empty_commit_subject_does_not_shift_the_fields: no git");
            return;
        }
        let dir = repo("empty-subject");
        git(
            dir.path(),
            &["commit", "--allow-empty", "--allow-empty-message", "-m", ""],
        );
        std::fs::write(dir.path().join("after.txt"), "x\n").expect("write");
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "after the empty one"]);

        let summary = summary_of(dir.path()).await;
        assert_eq!(summary.commits.len(), 4, "{:?}", summary.commits);
        assert_eq!(summary.commits[0].subject, "after the empty one");
        assert_eq!(
            summary.commits[1].subject, "",
            "an empty subject stays empty"
        );
        assert_eq!(
            summary.commits[1].author, "Test Author",
            "…and the author behind it is not shifted into its place: {:?}",
            summary.commits[1]
        );
        assert!(
            summary.commits[1].at.contains('T'),
            "the timestamp is a timestamp: {:?}",
            summary.commits[1]
        );
    }

    /// **A path that resolves outside the checkout is refused**, symlinks included.
    ///
    /// `git diff --no-index` runs against the filesystem, so a path through a symlink reads a file
    /// the session does not own — reproduced against a real git on exactly this fixture, where a
    /// text-only check (no `..`, no leading dash) passes it straight through. (Raised by a second
    /// review, as the highest-severity finding of that pass.)
    #[cfg(unix)] // `std::os::unix::fs::symlink`, and a POSIX symlink escape
    #[tokio::test]
    async fn a_path_through_a_symlink_cannot_leave_the_checkout() {
        if !git_available() {
            eprintln!("SKIPPED a_path_through_a_symlink_cannot_leave_the_checkout: no git");
            return;
        }
        let dir = repo("symlink");
        // A file outside the checkout, and a symlink to its directory from inside.
        let outside = TempDir::new("outside");
        std::fs::write(outside.path().join("secret.txt"), "not yours\n").expect("write");
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).expect("symlink");

        let result = diff_of(dir.path(), "worktree:link/secret.txt").await;
        let error = result.error.clone().unwrap_or_default();
        assert!(
            error.contains("outside the session's checkout"),
            "a path through a symlink must be refused: {error:?}"
        );
        assert!(result.files.is_empty());
        assert!(
            !format!("{result:?}").contains("not yours"),
            "the file's content must not appear anywhere in the reply"
        );

        // …and a path that really is inside still works, symlink or no symlink.
        std::fs::write(dir.path().join("inside.txt"), "mine\n").expect("write");
        let result = diff_of(dir.path(), "worktree:inside.txt").await;
        assert!(result.error.is_none(), "{result:?}");
        assert!(result.files[0].patch.contains("+mine"));
    }

    /// **A leaf symlink is not an escape, and must not be refused.**
    ///
    /// The guard above walks *ancestors*, and this is the case that makes that distinction matter:
    /// a symlink as the final component is an ordinary git entry, and git diffs its own text rather
    /// than its target — `new file mode 120000`, `+/etc/hosts`. Resolving the whole path (which is
    /// what `canonicalize` does) refuses it, which is a false refusal of something a session really
    /// has. (Raised by a third review; both behaviours reproduced against a real git.)
    #[cfg(unix)]
    #[tokio::test]
    async fn a_leaf_symlink_is_diffed_as_a_link_not_refused() {
        if !git_available() {
            eprintln!("SKIPPED a_leaf_symlink_is_diffed_as_a_link_not_refused: no git");
            return;
        }
        let dir = repo("leaf-symlink");
        std::os::unix::fs::symlink("/etc/hosts", dir.path().join("link.txt")).expect("symlink");

        let result = diff_of(dir.path(), "worktree:link.txt").await;
        assert!(
            result.error.is_none(),
            "a leaf symlink is not an escape: {result:?}"
        );
        assert!(
            result.files[0].patch.contains("/etc/hosts"),
            "the patch is the link's text: {:?}",
            result.files[0]
        );
        assert!(
            !result.files[0].patch.contains("localhost"),
            "…and never the target's content: {:?}",
            result.files[0]
        );
    }

    /// **A rename's counts come from the pair**, not from the destination alone.
    ///
    /// `git diff --numstat -- <new>` reports a whole-file addition for a pure rename — 27 added, 0
    /// removed on the fixture below — while the pair reports the rename's real `0 0`. Asking for one
    /// name also misses the row entirely in the rename-then-delete case, where git reports it under
    /// the *source*. (Raised by a second review, both halves.)
    #[tokio::test]
    async fn a_rename_counts_as_a_rename() {
        if !git_available() {
            eprintln!("SKIPPED a_rename_counts_as_a_rename: no git");
            return;
        }
        let dir = repo("rename-counts");
        let body: String = (1..=27).map(|n| format!("line {n}\n")).collect();
        std::fs::write(dir.path().join("old.txt"), &body).expect("write");
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "27 lines"]);
        git(dir.path(), &["mv", "old.txt", "new.txt"]);

        let summary = summary_of(dir.path()).await;
        let renamed = summary
            .changes
            .iter()
            .find(|c| c.status == VcsChangeStatus::Renamed)
            .expect("the staged rename is listed");
        assert_eq!(
            (renamed.added, renamed.removed),
            (Some(0), Some(0)),
            "a pure rename adds and removes nothing, whatever the destination alone says: {renamed:?}"
        );

        // The rename-then-delete case, where the row lives under the source name.
        std::fs::remove_file(dir.path().join("new.txt")).expect("remove");
        let summary = summary_of(dir.path()).await;
        let entry = summary
            .changes
            .iter()
            .find(|c| c.path == "new.txt")
            .unwrap_or_else(|| panic!("still listed: {:?}", summary.changes));
        assert_eq!(
            (entry.added, entry.removed),
            (Some(0), Some(27)),
            "git reports this one under the source; a destination-only lookup would say 0/0: {entry:?}"
        );
    }

    /// **A path is a literal, not a pattern.** `worktree:*` passes every validation rule and, as a
    /// pathspec, selects every file in the repository — reported under one filename. With the magic
    /// off it names a file called `*`, which does not exist, so the diff is empty. (Raised by an
    /// independent review; `git diff -- 'a*'` and `-- ':(literal)a*'` were compared by hand first.)
    #[tokio::test]
    async fn a_diff_path_is_a_literal_not_a_glob() {
        if !git_available() {
            eprintln!("SKIPPED a_diff_path_is_a_literal_not_a_glob: no git");
            return;
        }
        let dir = repo("literal");
        std::fs::write(dir.path().join("a1.txt"), "1\n").expect("write");
        std::fs::write(dir.path().join("a2.txt"), "2\n").expect("write");
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "two files"]);
        std::fs::write(dir.path().join("a1.txt"), "1\nx\n").expect("write");
        std::fs::write(dir.path().join("a2.txt"), "2\ny\n").expect("write");

        let glob = diff_of(dir.path(), "worktree:a*").await;
        assert!(glob.error.is_none(), "{glob:?}");
        assert!(
            glob.files.iter().all(|file| file.patch.is_empty()),
            "a glob must not select a1.txt and a2.txt under one name: {:?}",
            glob.files
        );

        // A real file whose name *looks* like a pattern is found exactly, not mismatched.
        std::fs::write(dir.path().join("we[ird].txt"), "w\n").expect("write");
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "bracket"]);
        std::fs::write(dir.path().join("we[ird].txt"), "w\nz\n").expect("write");
        let bracket = diff_of(dir.path(), "worktree:we[ird].txt").await;
        assert!(bracket.error.is_none(), "{bracket:?}");
        assert!(
            bracket.files[0].patch.contains("+z"),
            "the bracketed file itself: {:?}",
            bracket.files[0]
        );
    }

    /* -------------------------------------------------------------- *
     * vcs.diff against a real repository
     * -------------------------------------------------------------- */

    /// `worktree:<path>` on the modified file returns the line it changed.
    #[tokio::test]
    async fn a_worktree_diff_carries_the_changed_line() {
        if !git_available() {
            eprintln!("SKIPPED a_worktree_diff_carries_the_changed_line: no git");
            return;
        }
        let dir = repo("diff-worktree");
        std::fs::write(dir.path().join("tracked.txt"), "one\ntwo\nthree\n").expect("write");

        let result = diff_of(dir.path(), "worktree:tracked.txt").await;
        assert!(result.error.is_none(), "{result:?}");
        assert!(!result.truncated.unwrap_or(false));
        assert_eq!(result.files.len(), 1);
        let file = &result.files[0];
        assert_eq!(file.path, "tracked.txt");
        assert_eq!(file.status, VcsChangeStatus::Modified);
        assert!(file.patch.contains("+three"), "{}", file.patch);
        assert!(
            file.patch.contains("diff --git"),
            "the patch is verbatim git output, headers included"
        );
        assert_eq!(file.added, Some(1));
        assert_eq!(file.removed, Some(0));
    }

    /// An untracked file has no diff at all until it is added, so its whole content comes back as
    /// an added-file patch — and its counts stay absent, which is what the schema promises.
    #[tokio::test]
    async fn an_untracked_diff_is_the_whole_file_as_an_addition() {
        if !git_available() {
            eprintln!("SKIPPED an_untracked_diff_is_the_whole_file_as_an_addition: no git");
            return;
        }
        let dir = repo("diff-untracked");
        std::fs::write(dir.path().join("fresh.txt"), "brand new\n").expect("write");

        let result = diff_of(dir.path(), "worktree:fresh.txt").await;
        assert!(result.error.is_none(), "{result:?}");
        assert_eq!(result.files.len(), 1);
        let file = &result.files[0];
        assert_eq!(file.status, VcsChangeStatus::Untracked);
        assert!(file.patch.contains("+brand new"), "{}", file.patch);
        assert!(
            file.patch.contains("/dev/null"),
            "an added-file patch names /dev/null on the old side"
        );
    }

    /// An untracked **directory** is not a file: it has no patch and no counts.
    ///
    /// `git diff --no-index` on one exits 1 with an empty stdout and "Could not access
    /// '<dir>/null'" on stderr, so a reader that trusted the exit status would draw a session's new
    /// folder as an empty *file*. Measured against a real git rather than reasoned about, which is
    /// why the case is here at all.
    #[tokio::test]
    async fn an_untracked_directory_is_not_drawn_as_an_empty_file() {
        if !git_available() {
            eprintln!("SKIPPED an_untracked_directory_is_not_drawn_as_an_empty_file: no git");
            return;
        }
        let dir = repo("diff-untracked-dir");
        std::fs::create_dir_all(dir.path().join("sub/deep")).expect("mkdir");
        std::fs::write(dir.path().join("sub/deep/x.txt"), "x\n").expect("write");

        // The summary names it with the trailing separator git prints.
        let summary = summary_of(dir.path()).await;
        let folder = summary
            .changes
            .iter()
            .find(|change| change.path == "sub/")
            .expect("git status names an untracked directory with a trailing separator");
        assert_eq!(folder.status, VcsChangeStatus::Untracked);
        assert_eq!(folder.added, None);
        assert_eq!(folder.removed, None);

        let result = diff_of(dir.path(), "worktree:sub/").await;
        assert!(result.error.is_none(), "{result:?}");
        assert_eq!(result.files.len(), 1);
        assert_eq!(
            result.files[0].patch, "",
            "a directory is not an empty file"
        );
        assert_eq!(result.files[0].added, None);
        assert_eq!(result.files[0].binary, None);

        // A file *inside* an untracked directory still gets its patch, which is the case a client
        // actually clicks on.
        let inner = diff_of(dir.path(), "worktree:sub/deep/x.txt").await;
        assert!(inner.error.is_none(), "{inner:?}");
        assert!(inner.files[0].patch.contains("+x"), "{:?}", inner.files[0]);
    }

    /// A binary file's patch is `""` and its counts are absent, per the schema.
    #[tokio::test]
    async fn a_binary_diff_is_empty_rather_than_prose() {
        if !git_available() {
            eprintln!("SKIPPED a_binary_diff_is_empty_rather_than_prose: no git");
            return;
        }
        let dir = repo("diff-binary");
        std::fs::write(dir.path().join("blob.bin"), [0u8, 1, 2, 3, 255, 254]).expect("write");

        let result = diff_of(dir.path(), "worktree:blob.bin").await;
        assert!(result.error.is_none(), "{result:?}");
        assert_eq!(result.files.len(), 1);
        let file = &result.files[0];
        assert!(file.patch.is_empty(), "not a patch: {:?}", file.patch);
    }

    /// `commit:<sha>` on the newest commit returns that commit's file list and patch — and a
    /// **root** commit works too, which `git diff <sha>^` cannot do.
    #[tokio::test]
    async fn a_commit_diff_lists_the_files_it_touched() {
        if !git_available() {
            eprintln!("SKIPPED a_commit_diff_lists_the_files_it_touched: no git");
            return;
        }
        let dir = repo("diff-commit");
        let second = git(dir.path(), &["rev-parse", "HEAD"]);
        let result = diff_of(dir.path(), &format!("commit:{}", second.trim())).await;
        assert!(result.error.is_none(), "{result:?}");
        assert_eq!(result.files.len(), 1, "{:?}", result.files);
        assert_eq!(result.files[0].path, "tracked.txt");
        assert!(
            result.files[0].patch.contains("+two"),
            "{:?}",
            result.files[0]
        );

        // An abbreviated sha is what a client holds, and must resolve identically.
        let short = git(dir.path(), &["rev-parse", "--short", "HEAD"]);
        let abbreviated = diff_of(dir.path(), &format!("commit:{}", short.trim())).await;
        assert!(abbreviated.error.is_none(), "{abbreviated:?}");
        assert_eq!(abbreviated.files.len(), 1);

        // The root commit: `git show` answers it, `git diff <sha>^` exits 128.
        let root = git(dir.path(), &["rev-list", "--max-parents=0", "HEAD"]);
        let result = diff_of(dir.path(), &format!("commit:{}", root.trim())).await;
        assert!(
            result.error.is_none(),
            "a root commit must work: {result:?}"
        );
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].status, VcsChangeStatus::Added);
        assert!(
            result.files[0].patch.contains("+one"),
            "{:?}",
            result.files[0]
        );
    }

    /// A rename is reported as a rename, with the name the file had.
    ///
    /// `git show --name-status -z` prints a rename's paths **old then new**, the opposite of `git
    /// status`'s `-z` form, and neither order is what a reader would guess. A file with a space in
    /// it is used here because the two parses disagree about field *counts* for one, not just order.
    #[tokio::test]
    async fn a_renamed_file_keeps_its_old_name() {
        if !git_available() {
            eprintln!("SKIPPED a_renamed_file_keeps_its_old_name: no git");
            return;
        }
        let dir = repo("rename");
        std::fs::write(dir.path().join("old name.txt"), "content\n").expect("write");
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "add a file"]);
        git(dir.path(), &["mv", "old name.txt", "new name.txt"]);
        git(dir.path(), &["commit", "-m", "rename it"]);

        // In the commit that did it: one file, renamed, named as the tree has it.
        let head = git(dir.path(), &["rev-parse", "HEAD"]);
        let result = diff_of(dir.path(), &format!("commit:{}", head.trim())).await;
        assert!(result.error.is_none(), "{result:?}");
        let renamed = result
            .files
            .iter()
            .find(|file| file.status == VcsChangeStatus::Renamed)
            .unwrap_or_else(|| panic!("the rename was not reported: {:?}", result.files));
        assert_eq!(renamed.path, "new name.txt");
        assert_eq!(renamed.old_path.as_deref(), Some("old name.txt"));

        // **Its patch is the rename's**, not a whole-file addition under the new name: a pathspec
        // naming only the new path switches rename detection off for that invocation, and git then
        // prints `new file mode` for an `R100` rename — contradicting the status beside it. The
        // second path is what fixes it. (Raised by an independent review.)
        assert!(
            renamed.patch.contains("rename from old name.txt"),
            "the patch must name the source it was renamed from: {:?}",
            renamed.patch
        );
        assert!(
            renamed.patch.contains("rename to new name.txt"),
            "{:?}",
            renamed.patch
        );

        // And on the working tree, for a staged rename.
        git(dir.path(), &["mv", "new name.txt", "third name.txt"]);
        let summary = summary_of(dir.path()).await;
        let staged = summary
            .changes
            .iter()
            .find(|change| change.status == VcsChangeStatus::Renamed)
            .unwrap_or_else(|| panic!("the staged rename was not reported: {:?}", summary.changes));
        assert_eq!(staged.path, "third name.txt");
        assert_eq!(staged.old_path.as_deref(), Some("new name.txt"));

        // The staged rename's own diff, which is where the second pathspec matters most: git needs
        // both names to pair them.
        let result = diff_of(dir.path(), "worktree:third name.txt").await;
        assert!(result.error.is_none(), "{result:?}");
        assert!(
            result.files[0].patch.contains("rename from new name.txt"),
            "a staged rename's patch names its source: {:?}",
            result.files[0].patch
        );
        // **And its counts must agree with its patch**, which they did not: the numstat query named
        // only the destination, so a `R100` rename reported the whole file as added while the patch
        // beside it said `rename from`. Caught by reverting the numstat fix and watching every test
        // stay green — the same way this module's other order-sensitive defects were found.
        // (Raised by an independent review.)
        assert_eq!(
            (result.files[0].added, result.files[0].removed),
            (Some(0), Some(0)),
            "a rename whose patch says `rename from` cannot report a whole-file addition: {:?}",
            result.files[0]
        );
    }

    /// A pure rename's **worktree diff** reports the rename's counts, not a whole-file addition.
    ///
    /// Distinct from the case above because it is a different code path with its own numstat
    /// queries: `diff_worktree` builds its own pathspecs, and for a while only the destination was
    /// named there while the patch call beside it already named both. On a 27-line file that reads
    /// `27 added, 0 removed` next to a patch saying `rename from` — the numbers and the patch
    /// disagreeing about the same file. (Raised by an independent review.)
    #[tokio::test]
    async fn a_pure_rename_reports_rename_counts_not_an_addition() {
        if !git_available() {
            eprintln!("SKIPPED a_pure_rename_reports_rename_counts_not_an_addition: no git");
            return;
        }
        let dir = repo("rename-counts-worktree");
        let body: String = (1..=27).map(|n| format!("line {n}\n")).collect();
        std::fs::write(dir.path().join("old.txt"), &body).expect("write");
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "27 lines"]);
        git(dir.path(), &["mv", "old.txt", "new.txt"]);

        let result = diff_of(dir.path(), "worktree:new.txt").await;
        assert!(result.error.is_none(), "{result:?}");
        assert_eq!(result.files.len(), 1);
        let file = &result.files[0];
        assert_eq!(file.status, VcsChangeStatus::Renamed);
        assert_eq!(file.old_path.as_deref(), Some("old.txt"));
        assert!(
            file.patch.contains("rename from old.txt"),
            "the patch says rename: {:?}",
            file.patch
        );
        assert_eq!(
            (file.added, file.removed),
            (Some(0), Some(0)),
            "…and the counts must say the same thing, not 27 added: {file:?}"
        );
    }

    /// **The subdirectory case** — the bug the module header describes. A session whose cwd is
    /// below the root must still be able to read a file the summary listed.
    #[tokio::test]
    async fn a_diff_from_a_subdirectory_finds_the_file_the_summary_listed() {
        if !git_available() {
            eprintln!(
                "SKIPPED a_diff_from_a_subdirectory_finds_the_file_the_summary_listed: no git"
            );
            return;
        }
        let dir = repo("diff-subdir");
        std::fs::create_dir_all(dir.path().join("nested/deep")).expect("mkdir");
        std::fs::write(dir.path().join("nested/deep/f.txt"), "1\n").expect("write");
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "nested"]);
        std::fs::write(dir.path().join("nested/deep/f.txt"), "1\nchanged\n").expect("write");

        let sub = dir.path().join("nested/deep");
        let summary = summary_of(&sub).await;
        // `git status` reports root-relative paths even when run from the subdirectory — which is
        // exactly why the diff must run from the root rather than from the session's cwd.
        assert!(
            summary
                .changes
                .iter()
                .any(|change| change.path == "nested/deep/f.txt"),
            "{:?}",
            summary.changes
        );
        // …and the same path must reach a patch, not a warning about `nested/deep/nested/deep`.
        let result = diff_of(&sub, "worktree:nested/deep/f.txt").await;
        assert!(result.error.is_none(), "{result:?}");
        assert_eq!(result.files.len(), 1);
        assert!(
            result.files[0].patch.contains("+changed"),
            "the pathspec resolved against the wrong base: {:?}",
            result.files[0].patch
        );
    }

    /// A refused target is refused **before** a process exists: the runner here answers nothing at
    /// all, so a read that reached the process boundary would report a different reason.
    #[tokio::test]
    async fn a_refused_target_answers_without_running_git() {
        let view = GitView::with_runner(Arc::new(Unreachable));
        for (target, needle) in [
            ("--upload-pack=touch /tmp/pwned", "dash"),
            // Seven characters, so it clears the length check and reaches the character one.
            ("commit:HEAD~1x", "hexadecimal"),
            ("commit:abc", "7 to 40"),
            ("worktree:../../etc/passwd", "`..`"),
            ("worktree:with\na-newline", "newline"),
            ("sha:abc", "unknown diff target"),
        ] {
            let result = view.diff(&diff_cmd(target), Some("/tmp".to_owned())).await;
            let error = result.error.unwrap_or_default();
            assert!(
                error.contains(needle),
                "{target:?} gave {error:?}, expected it to mention {needle:?}"
            );
            assert_eq!(
                result.target, target,
                "the target is echoed even when refused"
            );
            assert!(result.files.is_empty());
        }
    }

    /// The same, at the highest level: a hostile *path* is refused before git sees it, so a
    /// repository that would answer for it is never asked.
    #[tokio::test]
    async fn a_hostile_path_never_reaches_the_repository() {
        if !git_available() {
            eprintln!("SKIPPED a_hostile_path_never_reaches_the_repository: no git");
            return;
        }
        let dir = repo("diff-hostile");
        // A file that a `--` would *not* have saved us from: `--output=<file>` writes a file.
        let result = diff_of(dir.path(), "worktree:--output=/tmp/pwned").await;
        assert!(result.error.is_some(), "{result:?}");
        assert!(result.files.is_empty());
        assert!(!Path::new("/tmp/pwned").exists(), "nothing was written");
    }

    /* -------------------------------------------------------------- *
     * issue references
     * -------------------------------------------------------------- */

    /// GitHub's autolink, as far as a subject alone can tell: a bare `#N` is a reference, and the
    /// shapes that only look like one are not.
    #[test]
    fn a_subject_yields_only_its_own_repositorys_references() {
        assert_eq!(
            issue_refs("fix(desktop): keep the draft (#1059)"),
            vec![1059]
        );
        assert_eq!(
            issue_refs("#12 at the start, and #34 at the end #56"),
            vec![12, 34, 56]
        );
        // Another repository's number is not this one's. Caught by the word-character rule: the
        // byte before `#` is the repository name's last letter.
        assert!(issue_refs("see AlayaGear/gear-cadre-plugins#5").is_empty());
        // A `/` directly before `#` is the case the `/` rule exists for, and the one above cannot
        // reach it: a URL path or a fragment link (`docs/#12`, `…/issues/#7`), which is a location,
        // not a reference. Measured: deleting the `/` rule left the line above green.
        assert!(issue_refs("see docs/#12 and https://example.com/a/#7").is_empty());
        // A repository name may **end in punctuation**, and `#N` after one is that repository's.
        assert!(issue_refs("fix o/gear-cadre#12 and o/repo.old#3 and a+#4").is_empty());
        assert!(issue_refs("see -#12 and .#34").is_empty());
        // A word, an anchor and an HTML entity are not references.
        assert!(issue_refs("issue#12 and page.html#34 and it&#39;s").is_empty());
        // The digits must end the token, and GitHub issues no `#0` or zero-led numbers.
        assert!(issue_refs("#12abc #0 #007").is_empty());
        // A number too long to be an issue does not overflow.
        assert!(issue_refs("#99999999999999999999").is_empty());
        assert!(issue_refs("# 12 and a lone #").is_empty());
    }

    /// Distinct, newest commit first, and capped — so the cap keeps what recent work names.
    #[test]
    fn references_are_distinct_newest_first_and_capped() {
        let commit = |subject: &str| VcsCommit {
            at: "2026-10-02T00:00:00Z".to_owned(),
            author: "a".to_owned(),
            sha: "0".repeat(40),
            short_sha: "0000000".to_owned(),
            subject: subject.to_owned(),
        };
        let commits = [
            commit("newest (#3)"),
            commit("also #1 and #3"),
            commit("oldest #2"),
        ];
        assert_eq!(referenced_numbers(&commits), vec![3, 1, 2]);

        let many: Vec<VcsCommit> = (1..=VCS_ISSUE_REF_LIMIT as i64 + 5)
            .map(|n| commit(&format!("#{n}")))
            .collect();
        let capped = referenced_numbers(&many);
        assert_eq!(capped.len(), VCS_ISSUE_REF_LIMIT);
        assert_eq!(
            capped.first(),
            Some(&1),
            "the newest commit's reference survives the cap"
        );
    }

    /// One alias per number, and the repository travels as variables rather than inside the text.
    #[test]
    fn the_query_asks_issue_or_pull_request_per_number() {
        let query = issues_query(&[7, 1059]);
        assert!(
            query.starts_with("query($owner:String!,$name:String!)"),
            "{query}"
        );
        assert!(query.contains("n7:issueOrPullRequest(number:7)"), "{query}");
        assert!(
            query.contains("n1059:issueOrPullRequest(number:1059)"),
            "{query}"
        );
        assert!(query.contains("__typename"), "{query}");
    }

    /// **The discrimination this whole read exists for.** A number that is a pull request, and a
    /// number the repository does not have, are dropped; only an `Issue` becomes a row. The reply
    /// shape is the one `gh` 2.101 printed against a real repository, `NOT_FOUND` included.
    ///
    /// The pull request carries a full `number`/`title`/`url` on purpose. The query's fragment is
    /// `... on Issue`, so a real reply gives a PR only its `__typename` — and a fixture shaped like
    /// that passes **with the `__typename` check deleted**, because the missing fields drop the row
    /// anyway. This was measured: the bare fixture stayed green with the check removed. A PR that
    /// does carry the fields (a future query that also selects them on `PullRequest`) is the case
    /// the check is for.
    #[test]
    fn a_pull_request_or_an_unknown_number_is_never_called_an_issue() {
        let stdout = r#"{"data":{"repository":{
            "n1134":{"__typename":"Issue","number":1134,"title":"show this session's commits","url":"https://github.com/o/r/issues/1134","state":"OPEN"},
            "n1061":{"__typename":"PullRequest","number":1061,"title":"a pull request","url":"https://github.com/o/r/pull/1061","state":"MERGED"},
            "n999999":null}},
            "errors":[{"type":"NOT_FOUND","path":["repository","n999999"]}]}"#;
        let issues =
            parse_gh_issues(stdout, &[1134, 1061, 999_999]).expect("a repository answered");
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].number, 1134);
        assert_eq!(issues[0].state.as_deref(), Some("OPEN"));

        // A `null` is "no such number" only when the reply says so. **Another error, or no error
        // named at all, is not that answer** and must not read as "not an issue".
        let forbidden = r#"{"data":{"repository":{"n7":null}},
            "errors":[{"type":"FORBIDDEN","path":["repository","n7"]}]}"#;
        assert!(
            parse_gh_issues(forbidden, &[7]).is_err(),
            "an unresolved number is not 'not an issue'"
        );
        let unexplained = r#"{"data":{"repository":{"n7":null}}}"#;
        assert!(parse_gh_issues(unexplained, &[7]).is_err());
        // An alias the reply does not carry at all is unresolved too.
        assert!(parse_gh_issues(r#"{"data":{"repository":{}}}"#, &[7]).is_err());
        // An Issue node missing a field is a malformed answer, not a silently dropped row.
        let malformed = r#"{"data":{"repository":{"n7":{"__typename":"Issue","number":7}}}}"#;
        assert!(parse_gh_issues(malformed, &[7]).is_err());

        // No repository at all is a failure with a reason, not an empty list.
        assert!(parse_gh_issues(r#"{"data":{"repository":null}}"#, &[1]).is_err());
        assert!(parse_gh_issues("not json", &[1]).is_err());
    }

    /// **Only a web address becomes a link** (#1103). The protocol's `ForgeWebUrl` refuses anything
    /// but `http(s)://`, and the client parses the reply with it, so a `javascript:` URL from `gh`
    /// would fail the whole reply there — or, to a consumer that did not parse, be a link that runs
    /// script. A pull request drops just that row, as a row with any malformed field does; an issue
    /// is a malformed answer, as an Issue node missing a field already is.
    #[test]
    fn a_forge_url_that_is_not_a_web_address_never_reaches_the_reply() {
        let prs = parse_gh_prs(
            r#"[{"number":1,"title":"A","url":"https://github.com/o/r/pull/1","headRefName":"a"},
                {"number":2,"title":"B","url":"javascript:alert(1)","headRefName":"b"},
                {"number":3,"title":"C","url":"file:///etc/passwd","headRefName":"c"},
                {"number":4,"title":"D","url":"https://[invalid","headRefName":"d"}]"#,
        )
        .expect("a list");
        assert_eq!(
            prs.iter().map(|pr| pr.number).collect::<Vec<_>>(),
            vec![1],
            "{prs:?}"
        );

        let hostile = r#"{"data":{"repository":{
            "n7":{"__typename":"Issue","number":7,"title":"t","url":"javascript:alert(1)"}}}}"#;
        assert!(parse_gh_issues(hostile, &[7]).is_err());
        let fine = r#"{"data":{"repository":{
            "n7":{"__typename":"Issue","number":7,"title":"t","url":"https://github.com/o/r/issues/7"}}}}"#;
        assert_eq!(parse_gh_issues(fine, &[7]).expect("an issue").len(), 1);

        // Each of zod's three rules, at the edge where a hand-rolled check disagreed with it.
        assert!(web_url("http://example.com/x").is_some());
        assert!(
            web_url("https://[invalid").is_none(),
            "not a URL to new URL()"
        );
        assert!(
            web_url("https://example.com:65536/").is_none(),
            "a port out of range"
        );
        assert!(
            web_url("HTTPS://example.com/").is_none(),
            "the regex reads the raw string"
        );
        // 2,048 UTF-16 units is the limit, counted the way JavaScript does: an emoji is two.
        let at_limit = format!("https://h/{}", "a".repeat(2048 - "https://h/".len()));
        assert!(web_url(&at_limit).is_some());
        assert!(web_url(&format!("{at_limit}a")).is_none());
        let emoji = format!("https://h/{}", "😀".repeat(1020));
        assert_eq!(emoji.chars().count(), 1030);
        assert!(web_url(&emoji).is_none(), "2,050 UTF-16 units");
    }

    /// **A failed pull-request listing must not cost the issues their answer (#1134 review).** The
    /// two are separate reads that succeed independently; `gh` here authenticates nothing for `pr
    /// list` and answers the GraphQL query anyway, which is the case a real token can produce and
    /// the one the first cut got wrong by gating one read on the other.
    #[cfg(unix)]
    #[tokio::test]
    async fn issues_are_resolved_even_when_the_pull_request_listing_fails() {
        use std::os::unix::fs::PermissionsExt;
        if !git_available() {
            eprintln!(
                "SKIPPED issues_are_resolved_even_when_the_pull_request_listing_fails: no git"
            );
            return;
        }
        let dir = repo("remote-issues-partial");
        git(
            dir.path(),
            &["remote", "add", "origin", "https://github.com/o/r.git"],
        );
        std::fs::write(dir.path().join("tracked.txt"), "x\n").unwrap();
        git(dir.path(), &["commit", "-qam", "fix the parser (#12)"]);

        let fake = dir.path().join("fake-gh.sh");
        std::fs::write(
            &fake,
            "#!/bin/sh\ncase \"$1\" in\n  auth) exit 1 ;;\n  api) echo '{\"data\":{\"repository\":{\"n12\":{\"__typename\":\"Issue\",\"number\":12,\"title\":\"a real issue\",\"url\":\"https://github.com/o/r/issues/12\",\"state\":\"OPEN\"}}}}' ;;\nesac\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        let view = GitView::new().with_gh(fake.as_os_str());
        let remote = view
            .remote(&remote_cmd(), Some(dir.path().display().to_string()))
            .await;
        assert!(remote.error.is_none(), "{remote:?}");
        assert_eq!(remote.prs, None, "the listing failed: {remote:?}");
        assert!(remote.unavailable.is_some(), "and says why: {remote:?}");
        assert_eq!(remote.issues.as_ref().map(Vec::len), Some(1), "{remote:?}");
        let issues = remote.issues.expect("the issue lookup is its own question");
        assert_eq!(issues[0].number, 12);
    }

    /* -------------------------------------------------------------- *
     * vcs.remote
     * -------------------------------------------------------------- */

    /// A real repository with a GitHub-shaped origin parses to the right slug; a non-GitHub origin
    /// yields no `github` — and neither path is an error.
    #[tokio::test]
    async fn a_remote_is_read_and_only_github_is_parsed() {
        if !git_available() {
            eprintln!("SKIPPED a_remote_is_read_and_only_github_is_parsed: no git");
            return;
        }
        let dir = repo("remote");
        let view = GitView::new();
        macro_rules! ask {
            ($path:expr) => {
                view.remote(&remote_cmd(), Some($path.display().to_string()))
                    .await
            };
        }

        // No origin at all: an answer with nothing in it, and no error.
        let bare = ask!(dir.path());
        assert!(bare.error.is_none(), "{bare:?}");
        assert_eq!(bare.remote_url, None);
        assert_eq!(bare.github, None);

        git(
            dir.path(),
            &[
                "remote",
                "add",
                "origin",
                "git@github.com:AlayaGear/gear-cadre.git",
            ],
        );
        let remote = ask!(dir.path());
        assert!(remote.error.is_none(), "{remote:?}");
        assert_eq!(
            remote.remote_url.as_deref(),
            Some("git@github.com:AlayaGear/gear-cadre.git")
        );
        let github = remote.github.clone().expect("a GitHub origin is parsed");
        assert_eq!(github.owner, "AlayaGear");
        assert_eq!(github.repo, "gear-cadre");
        // `prs`/`unavailable` are whatever `gh` says on this machine, and neither is an `error` —
        // the one assertion that matters is that a missing or unauthenticated `gh` cannot make this
        // reply a failure.
        assert!(
            remote.prs.is_some() || remote.unavailable.is_some(),
            "a GitHub remote reports either pull requests or a reason: {remote:?}"
        );

        // A look-alike host is not GitHub.
        git(
            dir.path(),
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com.evil.example/o/r.git",
            ],
        );
        let impostor = ask!(dir.path());
        assert!(impostor.github.is_none(), "{impostor:?}");
        assert!(impostor.error.is_none());
    }

    /// A branch beginning with a dash never reaches `gh` — the same rule the diff target gets, for
    /// the same reason. Git's own `check-ref-format` forbids one, so this can only arrive from a
    /// hand-written `HEAD`, which is exactly the case worth pinning.
    #[tokio::test]
    async fn a_detached_or_dashed_branch_is_reported_rather_than_asked_about() {
        if !git_available() {
            eprintln!(
                "SKIPPED a_detached_or_dashed_branch_is_reported_rather_than_asked_about: no git"
            );
            return;
        }
        let dir = repo("remote-detached");
        git(
            dir.path(),
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/AlayaGear/gear-cadre.git",
            ],
        );
        git(dir.path(), &["checkout", "--detach", "HEAD"]);
        let remote = GitView::new()
            .remote(&remote_cmd(), Some(dir.path().display().to_string()))
            .await;
        assert!(remote.error.is_none(), "{remote:?}");
        assert_eq!(
            remote.unavailable.as_deref(),
            Some("the checkout is not on a branch"),
            "a detached checkout has no branch to ask about: {remote:?}"
        );
        assert_eq!(remote.prs, None);
    }

    /// **With `gh` absent, the references are still reported — as references, with the reason.**
    ///
    /// On a real repository whose commits carry `#N`: the numbers come out of the real `git log`,
    /// newest commit first and distinct, and with no forge to ask there are **no issue rows** —
    /// nothing is promoted to an issue that nobody checked — while `issuesUnavailable` says why. A
    /// branch whose commits reference nothing reports no numbers at all, rather than an empty list
    /// a client would have to tell apart from "none found".
    #[tokio::test]
    async fn references_without_a_forge_are_reported_as_references() {
        if !git_available() {
            eprintln!("SKIPPED references_without_a_forge_are_reported_as_references: no git");
            return;
        }
        let dir = repo("remote-refs");
        git(
            dir.path(),
            &["remote", "add", "origin", "https://github.com/o/r.git"],
        );
        let view = GitView::new().with_gh("cadre-test-no-such-gh-binary");
        let cmd = remote_cmd();
        let cwd = dir.path().display().to_string();

        // `repo()`'s two commits reference nothing.
        let quiet = view.remote(&cmd, Some(cwd.clone())).await;
        assert!(quiet.error.is_none(), "{quiet:?}");
        assert_eq!(quiet.referenced_numbers, None, "{quiet:?}");
        assert_eq!(quiet.issues, None);

        for (n, subject) in [
            (3, "fix the parser (#12)"),
            (4, "follow-up to #12, see o/other#99"),
            (5, "feat: the newest (#40)"),
        ] {
            std::fs::write(dir.path().join("tracked.txt"), "x\n".repeat(n)).expect("write");
            git(dir.path(), &["commit", "-am", subject]);
        }
        let remote = view.remote(&cmd, Some(cwd)).await;
        assert!(
            remote.error.is_none(),
            "a missing gh is not an error: {remote:?}"
        );
        assert_eq!(
            remote.referenced_numbers,
            Some(vec![40, 12]),
            "newest first, distinct, and not another repository's #99: {remote:?}"
        );
        assert_eq!(
            remote.issues, None,
            "nothing is called an issue unchecked: {remote:?}"
        );
        let why = remote
            .issues_unavailable
            .expect("the reason the forge was not asked");
        assert!(why.contains("gh is not available"), "{why}");
    }

    /// A runner that fails every call, so a read that reaches the process boundary says so instead
    /// of quietly succeeding.
    #[derive(Debug)]
    struct Unreachable;

    #[async_trait::async_trait]
    impl GitRunner for Unreachable {
        async fn run(&self, _cwd: &Path, args: &[&str]) -> cadre_vcs::Result<RunResult> {
            panic!("a process was spawned for {args:?}, which must have been refused first")
        }
    }

    /// A git that **cannot be run at all** — a spawn failure, which on Windows is what a missing
    /// `git` gives and on any platform is what a timeout gives.
    ///
    /// Distinct from [`Unreachable`], which asserts no process was reached; this one is reached and
    /// fails. The two answer different questions, and #1063 needed both: "was git consulted" is a
    /// claim about a guard, and "what does the reader see when git dies" is a claim about honesty.
    #[derive(Debug)]
    struct SpawnFails;

    #[async_trait::async_trait]
    impl GitRunner for SpawnFails {
        async fn run(&self, _cwd: &Path, args: &[&str]) -> cadre_vcs::Result<RunResult> {
            Err(cadre_vcs::VcsError::Message(format!(
                "no git here ({})",
                args.join(" ")
            )))
        }
    }

    /// **A git that cannot be run is an error, not an answer** (#1063, raised by an independent
    /// review).
    ///
    /// The defect this pins: `soft()` used to fold a spawn failure and a timeout into `None` along
    /// with a legitimate non-zero exit, so a daemon that could not run `git` reported "a clean
    /// working tree", "this file did not change" and — worst — `notRepo: true`. Every one of those is
    /// a confident statement about somebody's work, made with no evidence, in a card that has no
    /// other way to say "I could not look".
    ///
    /// Asserted for all three reads, because the folding happened at six call sites and a fix at one
    /// of them would leave the others lying.
    #[tokio::test]
    async fn a_git_that_cannot_be_run_is_an_error_rather_than_an_empty_answer() {
        let view = GitView::with_runner(Arc::new(SpawnFails));

        let summary = view.summary(&summary_cmd(), Some("/tmp".to_owned())).await;
        assert!(
            summary.error.is_some(),
            "a git that cannot be run reported a repository state instead: {summary:?}"
        );
        assert!(
            summary.repo.is_none() && summary.not_repo != Some(true),
            "and it must not claim the folder is not a repository: {summary:?}"
        );

        let diff = view
            .diff(&diff_cmd("worktree:a.txt"), Some("/tmp".to_owned()))
            .await;
        assert!(
            diff.error.is_some(),
            "a diff of a checkout nobody could read came back as no changes: {diff:?}"
        );
        assert!(diff.files.is_empty());

        let remote = view.remote(&remote_cmd(), Some("/tmp".to_owned())).await;
        assert!(
            remote.error.is_some(),
            "a remote read against a git that cannot run reported no remote: {remote:?}"
        );
    }
}
