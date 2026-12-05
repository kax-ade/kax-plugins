//! Native Rust forge plugin implementation (`cadre.github` and `cadre.gitlab`).
//!
//! Extracted out of `cadred/src/forges.rs` onto `cadre-plugin-sdk` + the kernel `cadre.history`
//! service so GitHub and GitLab run completely out-of-process with zero domain code in the kernel.

mod github_preview;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::time::Duration;

use async_trait::async_trait;
use cadre_plugin_sdk::{
    CallRequest, CallResponse, NativePlugin, PluginContext, PluginError, PluginManifestInfo,
};
use cadre_protocol::generated::{EventKind, SessionHistoryEvent};
use serde_json::{json, Value};

pub const GITHUB_PLUGIN_ID: &str = "cadre.github";
pub const GITLAB_PLUGIN_ID: &str = "cadre.gitlab";

const CLI_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const GIT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_LISTED: usize = 20;
const MAX_ISSUES: usize = 10;
const MAX_OUTPUT_LINES: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forge {
    GitHub,
    GitLab,
}

impl Forge {
    #[must_use]
    pub fn plugin_id(self) -> &'static str {
        match self {
            Self::GitHub => GITHUB_PLUGIN_ID,
            Self::GitLab => GITLAB_PLUGIN_ID,
        }
    }

    #[must_use]
    pub fn service_id(self) -> &'static str {
        match self {
            Self::GitHub => "cadre.github.service",
            Self::GitLab => "cadre.gitlab.service",
        }
    }

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
        }
    }

    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
        }
    }

    #[must_use]
    pub fn default_host(self) -> &'static str {
        match self {
            Self::GitHub => "github.com",
            Self::GitLab => "gitlab.com",
        }
    }

    #[must_use]
    pub fn cli(self) -> &'static str {
        match self {
            Self::GitHub => "gh",
            Self::GitLab => "glab",
        }
    }

    #[must_use]
    pub fn request_kind(self) -> &'static str {
        match self {
            Self::GitHub => "pullRequest",
            Self::GitLab => "mergeRequest",
        }
    }

    #[must_use]
    pub fn create_words(self) -> [&'static str; 2] {
        match self {
            Self::GitHub => ["pr", "create"],
            Self::GitLab => ["mr", "create"],
        }
    }

    fn request_path(self, path: &str) -> Option<(String, i64)> {
        let path = path.trim_end_matches('/');
        let (project, number) = match self {
            Self::GitHub => {
                let (project, number) = path.rsplit_once("/pull/")?;
                let project = project.trim_start_matches('/');
                let (owner, repo) = project.split_once('/')?;
                if owner.is_empty() || repo.is_empty() || repo.contains('/') {
                    return None;
                }
                (project.to_owned(), number)
            }
            Self::GitLab => {
                let (project, number) = path.rsplit_once("/-/merge_requests/")?;
                let project = project.trim_start_matches('/');
                if project.is_empty() || !project.contains('/') {
                    return None;
                }
                (project.to_owned(), number)
            }
        };
        if number.is_empty()
            || number.starts_with('0')
            || !number.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        Some((project, number.parse().ok()?))
    }
}

fn hosts(forge: Forge, config: &Value) -> Vec<String> {
    let mut hosts = vec![forge.default_host().to_owned()];
    if let Some(extra) = config.get("hosts").and_then(Value::as_str) {
        for host in extra.split(|c: char| c == ',' || c.is_whitespace()) {
            let host = host.trim().to_ascii_lowercase();
            if !host.is_empty()
                && host.len() <= 253
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
                && !hosts.contains(&host)
            {
                hosts.push(host);
            }
        }
    }
    hosts
}

#[must_use]
pub fn parse_remote(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    let (host, path) = if let Some((_scheme, rest)) = url.split_once("://") {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let host = host.split(':').next().unwrap_or(host);
        (host, path)
    } else if let Some((authority, path)) = url.split_once(':') {
        if authority.contains('/') {
            return None;
        }
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        (host, path)
    } else {
        return None;
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some((host.to_ascii_lowercase(), path.to_owned()))
}

fn https_on(url: &str, hosts: &[String]) -> Option<String> {
    let rest = url.trim().strip_prefix("https://")?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    if authority.contains('@') || authority.is_empty() {
        return None;
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or(authority)
        .to_ascii_lowercase();
    if !hosts.contains(&host) {
        return None;
    }
    let path = path.split(['?', '#']).next().unwrap_or("");
    Some(format!("/{path}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    pub host: String,
    pub project: String,
    pub number: i64,
    pub url: String,
}

fn command_text(input: &Value) -> Option<String> {
    let command = input.get("command").or_else(|| input.get("cmd"))?;
    if let Some(text) = command.as_str() {
        return Some(text.to_owned());
    }
    let argv: Vec<&str> = command
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<_>>()?;
    let shell = |word: &str| {
        let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
        matches!(base, "bash" | "sh" | "zsh")
    };
    if argv.len() == 3 && shell(argv[0]) && matches!(argv[1], "-c" | "-lc") {
        return Some(argv[2].to_owned());
    }
    Some(
        argv.iter()
            .map(|part| format!("'{}'", part.replace('\'', "'\\''")))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn shell_segments(command: &str) -> Option<Vec<Vec<String>>> {
    let mut segments = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let chars: Vec<char> = command.chars().collect();
    let mut i = 0;
    let flush_word = |word: &mut String, words: &mut Vec<String>| {
        if !word.is_empty() {
            words.push(std::mem::take(word));
        }
    };
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && quote != Some('\'') {
            i += 1;
            word.push(*chars.get(i)?);
            i += 1;
            continue;
        }
        if let Some(open) = quote {
            if open == '"' && matches!(c, '$' | '`') {
                return None;
            }
            if c == open {
                quote = None;
            } else {
                word.push(c);
            }
            i += 1;
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '&' if chars.get(i + 1) == Some(&'&') => {
                flush_word(&mut word, &mut words);
                if !words.is_empty() {
                    segments.push(std::mem::take(&mut words));
                }
                i += 1;
            }
            ';' | '\n' => {
                flush_word(&mut word, &mut words);
                if !words.is_empty() {
                    segments.push(std::mem::take(&mut words));
                }
            }
            '$' => {
                if word.is_empty() && words.is_empty() {
                    return None;
                }
                let next = *chars.get(i + 1)?;
                if !next.is_ascii_alphabetic() && next != '_' {
                    return None;
                }
                word.push(c);
            }
            '|' | '&' | '(' | ')' | '<' | '>' | '`' | '{' | '}' => return None,
            c if c.is_whitespace() => flush_word(&mut word, &mut words),
            c => word.push(c),
        }
        i += 1;
    }
    if quote.is_some() {
        return None;
    }
    flush_word(&mut word, &mut words);
    if !words.is_empty() {
        segments.push(words);
    }
    Some(segments)
}

fn attempts_creation(forge: Forge, command: &str) -> bool {
    let [noun, verb] = forge.create_words();
    let tokens: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')'))
        .map(|token| token.trim_matches(|c| c == '\'' || c == '"'))
        .filter(|token| !token.is_empty())
        .collect();
    tokens.windows(2).enumerate().any(|(index, pair)| {
        pair == [noun, verb]
            && tokens[..index].iter().rev().any(|token| {
                let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
                base == forge.cli()
            })
    })
}

fn created_by(forge: Forge, command: &str, output: &str, hosts: &[String]) -> Option<Created> {
    let segments = shell_segments(skip_powershell_body_file(command))?;
    let [noun, verb] = forge.create_words();
    let index = segments.iter().position(|segment| {
        let Some(args) = cli_args(forge, segment) else {
            return false;
        };
        args.starts_with(&[noun.to_owned(), verb.to_owned()])
            && !args.iter().any(|arg| arg == "--dry-run")
    })?;
    if segments[..index].iter().any(|part| {
        part.first().map(String::as_str) != Some("cd")
            && !(part.first().map(String::as_str) == Some("git")
                && matches!(part.get(1).map(String::as_str), Some("push" | "add")))
    }) || segments[index + 1..]
        .iter()
        .any(|part| !quiet_followup(forge, part))
    {
        return None;
    }
    let mut found = Vec::new();
    for line in output.lines().take(MAX_OUTPUT_LINES) {
        let line = line.trim();
        let Some(path) = https_on(line, hosts) else {
            continue;
        };
        let Some((project, number)) = forge.request_path(&path) else {
            continue;
        };
        let host = line["https://".len()..]
            .split(['/', ':'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        found.push(Created {
            host,
            project,
            number,
            url: line.to_owned(),
        });
    }
    (found.len() == 1).then(|| found.remove(0))
}

fn cli_args(forge: Forge, mut words: &[String]) -> Option<&[String]> {
    while words.first().is_some_and(|word| {
        word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !name.starts_with(|c: char| c.is_ascii_digit())
        })
    }) {
        words = &words[1..];
    }
    let program = words.first()?;
    let program = program.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    if program.strip_suffix(".exe").unwrap_or(&program) != forge.cli() {
        return None;
    }
    words = &words[1..];
    while matches!(
        words.first().map(String::as_str),
        Some("-R" | "--repo" | "--hostname")
    ) {
        words = words.get(2..)?;
    }
    Some(words)
}

fn quiet_followup(forge: Forge, words: &[String]) -> bool {
    if words == ["git", "status", "--short"] {
        return true;
    }
    if forge != Forge::GitHub {
        return false;
    }
    let Some([noun, verb, args @ ..]) = cli_args(forge, words) else {
        return false;
    };
    if noun != "pr" || verb != "view" {
        return false;
    }
    let args = match args {
        [repo, slug, rest @ ..] if (repo == "-R" || repo == "--repo") && !slug.starts_with('-') => {
            rest
        }
        _ => args,
    };
    let flags = match args {
        [reference, flags @ ..] if !reference.starts_with('-') => flags,
        _ => args,
    };
    matches!(flags, [flag, fields] if flag == "--json" && !fields.is_empty()
        && fields.bytes().all(|byte| byte.is_ascii_alphabetic() || byte == b','))
}

fn skip_powershell_body_file(command: &str) -> &str {
    static OPEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^\s*(\$\w+)\s*=\s*Join-Path\s+\$env:TEMP\s+'[^'\r\n]+'\s*;\s*@'\r?\n",
        )
        .expect("valid regex")
    });
    static CLOSE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?m)^'@").expect("valid regex"));
    static WRITE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^'@\s*\|\s*Set-Content\s+-LiteralPath\s+(\$\w+)\s+-Encoding\s+utf8\s*;",
        )
        .expect("valid regex")
    });
    let Some(open) = OPEN.captures(command) else {
        return command;
    };
    let rest = &command[open.get(0).expect("full match").end()..];
    let Some(close) = CLOSE.find(rest) else {
        return command;
    };
    let tail = &rest[close.start()..];
    let Some(write) = WRITE.captures(tail) else {
        return command;
    };
    if !write[1].eq_ignore_ascii_case(&open[1]) {
        return command;
    }
    &tail[write.get(0).expect("full match").end()..]
}

fn succeeded(data: &Value, needs_verdict: bool) -> Option<bool> {
    let is_error = data.get("isError").and_then(Value::as_bool);
    let exit = data.get("exitCode").and_then(Value::as_i64);
    if needs_verdict && is_error.is_none() && exit.is_none() {
        return None;
    }
    let output = data.get("output").and_then(Value::as_str).unwrap_or("");
    let envelope_failed = output.lines().any(|line| {
        line.strip_prefix("Process exited with code ")
            .and_then(|code| code.trim().parse::<i64>().ok())
            .is_some_and(|code| code != 0)
    });
    Some(is_error != Some(true) && exit.is_none_or(|code| code == 0) && !envelope_failed)
}

#[must_use]
pub fn created_reviews(
    forge: Forge,
    events: &[SessionHistoryEvent],
    hosts: &[String],
) -> (Vec<Created>, bool) {
    let mut created: Vec<Created> = Vec::new();
    let mut complete = true;
    let mut pending: HashMap<String, String> = HashMap::new();
    let mut collect =
        |command: &str, data: &Value, needs_verdict: bool, created: &mut Vec<Created>| {
            if !attempts_creation(forge, command) {
                return;
            }
            match succeeded(data, needs_verdict) {
                Some(true) => {
                    let output = data.get("output").and_then(Value::as_str).unwrap_or("");
                    match created_by(forge, command, output, hosts) {
                        Some(one) => created.push(one),
                        None => complete = false,
                    }
                }
                Some(false) | None => complete = false,
            }
        };
    for event in events {
        let Some(data) = event.event.data.as_ref() else {
            continue;
        };
        if forge == Forge::GitHub && event.event.kind == EventKind::Pr {
            if let Some(url) = data.get("url").and_then(Value::as_str) {
                if let Some((project, number)) =
                    https_on(url, hosts).and_then(|path| forge.request_path(&path))
                {
                    let host = url["https://".len()..]
                        .split(['/', ':'])
                        .next()
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    created.push(Created {
                        host,
                        project,
                        number,
                        url: url.to_owned(),
                    });
                }
            }
            continue;
        }
        if event.event.kind == EventKind::Status
            && data.get("phase").and_then(Value::as_str) == Some("codex_command_completed")
        {
            if let Some(detail) = data.get("detail") {
                if let Some(command) = command_text(detail) {
                    collect(&command, detail, true, &mut created);
                }
            }
            continue;
        }
        let Some(id) = data.get("toolCallId").and_then(Value::as_str) else {
            continue;
        };
        match event.event.kind {
            EventKind::ToolCall => {
                if let Some(command) = data.get("input").and_then(command_text) {
                    pending.insert(id.to_owned(), command);
                }
            }
            EventKind::ToolResult => {
                if let Some(command) = pending.remove(id) {
                    collect(&command, data, false, &mut created);
                }
            }
            _ => {}
        }
    }
    let mut seen = HashSet::new();
    created.retain(|one| seen.insert((one.host.clone(), one.project.clone(), one.number)));
    (created, complete)
}

pub(crate) struct Output {
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) ok: bool,
}

pub(crate) async fn run(
    program: &OsStr,
    args: &[&str],
    dir: Option<&str>,
    timeout: Duration,
) -> Result<Output, String> {
    use std::process::Stdio;
    let mut command = cadre_process::tokio_command(program);
    command.args(args);
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    command.stdin(Stdio::null());
    command.env("GH_PROMPT_DISABLED", "1");
    command.env("GH_NO_UPDATE_NOTIFIER", "1");
    command.env("GLAB_NO_PROMPT", "1");
    command.env("NO_PROMPT", "1");
    command.env("GIT_TERMINAL_PROMPT", "0");
    command.env("LC_ALL", "C");
    command.kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let name = program.to_string_lossy().into_owned();
    match tokio::time::timeout(timeout, command.output()).await {
        Err(_) => Err(format!("{name} did not answer in time")),
        Ok(Err(err)) => Err(format!("{name} is not available on this machine: {err}")),
        Ok(Ok(output)) => Ok(Output {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            ok: output.status.success(),
        }),
    }
}

pub(crate) fn first_line(text: &str) -> &str {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim()
}

#[derive(Clone, Debug, PartialEq)]
struct Observed {
    number: i64,
    title: String,
    url: String,
    head: Option<String>,
    base: Option<String>,
}

fn parse_gh(stdout: &str) -> Result<Vec<Observed>, String> {
    let rows: Vec<Value> = serde_json::from_str(stdout)
        .map_err(|err| format!("gh's reply was not a JSON list: {err}"))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            Some(Observed {
                number: row.get("number")?.as_i64()?,
                title: row.get("title")?.as_str()?.to_owned(),
                url: row.get("url")?.as_str()?.to_owned(),
                head: row
                    .get("headRefName")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                base: row
                    .get("baseRefName")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
        })
        .take(MAX_LISTED)
        .collect())
}

fn parse_glab(stdout: &str) -> Result<Vec<Observed>, String> {
    let rows: Vec<Value> = serde_json::from_str(stdout)
        .map_err(|err| format!("glab's reply was not a JSON list: {err}"))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            Some(Observed {
                number: row.get("iid")?.as_i64()?,
                title: row.get("title")?.as_str()?.to_owned(),
                url: row.get("web_url")?.as_str()?.to_owned(),
                head: row
                    .get("source_branch")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                base: row
                    .get("target_branch")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
        })
        .take(MAX_LISTED)
        .collect())
}

async fn list_open(
    forge: Forge,
    program: &OsStr,
    host: &str,
    project: &str,
    branch: &str,
) -> Result<Vec<Observed>, String> {
    if branch.starts_with('-') || project.starts_with('-') {
        return Err("the branch or project name starts with a dash".to_owned());
    }
    let auth = run(
        program,
        &["auth", "status", "--hostname", host],
        None,
        CLI_TIMEOUT,
    )
    .await?;
    if !auth.ok {
        return Err(format!(
            "{} is not signed in to {host} on this machine",
            forge.cli()
        ));
    }
    let limit = MAX_LISTED.to_string();
    match forge {
        Forge::GitHub => {
            let repo = if host == forge.default_host() {
                project.to_owned()
            } else {
                format!("{host}/{project}")
            };
            let out = run(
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
                    "number,title,headRefName,baseRefName,url",
                    "--limit",
                    &limit,
                ],
                None,
                CLI_TIMEOUT,
            )
            .await?;
            if !out.ok {
                return Err(format!(
                    "gh could not list pull requests: {}",
                    first_line(&out.stderr)
                ));
            }
            parse_gh(&out.stdout)
        }
        Forge::GitLab => {
            let repo = format!("https://{host}/{project}");
            let out = run(
                program,
                &[
                    "mr",
                    "list",
                    "--repo",
                    &repo,
                    "--source-branch",
                    branch,
                    "--output",
                    "json",
                    "--per-page",
                    &limit,
                ],
                None,
                CLI_TIMEOUT,
            )
            .await?;
            if !out.ok {
                return Err(format!(
                    "glab could not list merge requests: {}",
                    first_line(&out.stderr)
                ));
            }
            parse_glab(&out.stdout)
        }
    }
}

fn extract_issue_numbers(text: &str) -> Vec<i64> {
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?:^|[\s(])#([1-9][0-9]{0,7})\b").unwrap());
    let mut set = BTreeSet::new();
    for cap in RE.captures_iter(text) {
        if let Ok(num) = cap[1].parse::<i64>() {
            set.insert(num);
            if set.len() >= MAX_ISSUES {
                break;
            }
        }
    }
    set.into_iter().collect()
}

async fn resolve_github_issues(program: &OsStr, root: &str, host: &str, project: &str) -> Value {
    let git: &OsStr = "git".as_ref();
    let log = run(
        git,
        &["log", "-n", "20", "--format=%B"],
        Some(root),
        GIT_TIMEOUT,
    )
    .await;
    let referenced = match log {
        Ok(out) if out.ok => extract_issue_numbers(&out.stdout),
        _ => Vec::new(),
    };
    if referenced.is_empty() {
        return json!({
            "issues": [],
            "referencedNumbers": [],
            "unavailable": null,
        });
    }
    let mut resolved = Vec::new();
    let mut unavailable: Option<String> = None;
    for num in &referenced {
        let endpoint = format!("repos/{project}/issues/{num}");
        match run(
            program,
            &["api", "--hostname", host, "--method", "GET", &endpoint],
            None,
            CLI_TIMEOUT,
        )
        .await
        {
            Ok(out) if out.ok => {
                if let Ok(val) = serde_json::from_str::<Value>(&out.stdout) {
                    if val.get("pull_request").is_none() {
                        resolved.push(json!({
                            "number": val["number"],
                            "title": val["title"],
                            "state": val["state"],
                            "url": val["html_url"],
                        }));
                    }
                }
            }
            Ok(out) => {
                if unavailable.is_none() {
                    unavailable = Some(first_line(&out.stderr).to_owned());
                }
            }
            Err(err) => {
                if unavailable.is_none() {
                    unavailable = Some(err);
                }
            }
        }
    }
    json!({
        "issues": resolved,
        "referencedNumbers": referenced,
        "unavailable": unavailable,
    })
}

/// Native plugin serving either `cadre.github` or `cadre.gitlab`.
pub struct ForgePlugin {
    forge: Forge,
    program: OsString,
}

impl ForgePlugin {
    #[must_use]
    pub fn new(forge: Forge) -> Self {
        Self {
            forge,
            program: forge.cli().into(),
        }
    }

    async fn review_requests(
        &self,
        ctx: &PluginContext,
        root: &str,
        session_id: &str,
        config: &Value,
    ) -> Value {
        let forge = self.forge;
        let hosts = hosts(forge, config);
        let not_applicable = json!({ "applies": false, "forge": forge.wire() });
        let git: &OsStr = "git".as_ref();
        let Ok(origin) = run(
            git,
            &["remote", "get-url", "origin"],
            Some(root),
            GIT_TIMEOUT,
        )
        .await
        else {
            return not_applicable;
        };
        if !origin.ok {
            return not_applicable;
        }
        let Some((host, project)) = parse_remote(first_line(&origin.stdout)) else {
            return not_applicable;
        };
        if !hosts.contains(&host) || (forge == Forge::GitHub && project.matches('/').count() != 1) {
            return not_applicable;
        }
        let branch = run(
            git,
            &["rev-parse", "--abbrev-ref", "HEAD"],
            Some(root),
            GIT_TIMEOUT,
        )
        .await
        .ok()
        .filter(|out| out.ok)
        .map(|out| first_line(&out.stdout).to_owned())
        .filter(|branch| !branch.is_empty() && branch != "HEAD");

        let (observed, unavailable) = match &branch {
            None => (
                Vec::new(),
                Some("the checkout is not on a branch".to_owned()),
            ),
            Some(branch) => match list_open(forge, &self.program, &host, &project, branch).await {
                Ok(rows) => (rows, None),
                Err(reason) => (Vec::new(), Some(reason)),
            },
        };

        let issues =
            if forge == Forge::GitHub && host == forge.default_host() && unavailable.is_none() {
                resolve_github_issues(&self.program, root, &host, &project).await
            } else {
                Value::Null
            };

        let (created, session_complete) = if ctx.has_service("cadre.history") {
            match ctx.history_events(session_id).await {
                Ok(reply) if reply.get("available").and_then(Value::as_bool) == Some(true) => {
                    let read_whole = reply
                        .get("complete")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let events: Vec<SessionHistoryEvent> = reply
                        .get("events")
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    let (created, complete) = created_reviews(forge, &events, &hosts);
                    (created, read_whole && complete)
                }
                _ => (Vec::new(), false),
            }
        } else {
            (Vec::new(), false)
        };

        let mut requests: Vec<Value> = Vec::new();
        let mut matched = HashSet::new();
        for row in &observed {
            let by_session = created
                .iter()
                .any(|one| one.host == host && one.project == project && one.number == row.number);
            if by_session {
                matched.insert(row.number);
            }
            requests.push(json!({
                "forge": forge.wire(),
                "instance": host,
                "project": project,
                "number": row.number,
                "kind": forge.request_kind(),
                "title": row.title,
                "url": row.url,
                "state": "open",
                "head": row.head,
                "base": row.base,
                "provenance": { "observedOnRemote": true, "createdBySession": by_session },
            }));
        }
        for one in &created {
            if one.host == host && one.project == project && matched.contains(&one.number) {
                continue;
            }
            requests.push(json!({
                "forge": forge.wire(),
                "instance": one.host,
                "project": one.project,
                "number": one.number,
                "kind": forge.request_kind(),
                "url": one.url,
                "state": "unknown",
                "provenance": { "observedOnRemote": false, "createdBySession": true },
            }));
        }
        json!({
            "applies": true,
            "forge": forge.wire(),
            "kind": forge.request_kind(),
            "remote": { "name": "origin", "host": host, "project": project },
            "requests": requests,
            "observed": unavailable.is_none(),
            "unavailable": unavailable,
            "sessionComplete": session_complete,
            "issues": issues,
        })
    }
}

#[async_trait]
impl NativePlugin for ForgePlugin {
    fn info(&self) -> PluginManifestInfo {
        PluginManifestInfo {
            plugin_id: self.forge.plugin_id().into(),
            plugin_version: env!("CARGO_PKG_VERSION").into(),
            services: vec![self.forge.service_id().into()],
            hooks: Vec::new(),
        }
    }

    async fn call(
        &self,
        ctx: &PluginContext,
        req: CallRequest,
    ) -> Result<CallResponse, PluginError> {
        let link_preview = self.forge == Forge::GitHub && req.method == "linkPreview";
        if req.method != "reviewRequests" && !link_preview {
            return Err(PluginError::new(
                "UNKNOWN_METHOD",
                format!("{} has no '{}' endpoint.", self.forge.name(), req.method),
            ));
        }
        let Some(session_id) = req.caller.session_id.clone() else {
            return Err(PluginError::new(
                "NEEDS_SESSION",
                format!("{} reads review requests for a chat.", self.forge.name()),
            ));
        };
        let config = &req.caller.settings;
        let is_owner = req.caller.role.as_deref() == Some("owner");
        let shared = config.get("share").and_then(Value::as_str) == Some("collaborators");
        if !is_owner && !shared {
            return Err(PluginError::new(
                "owner-only",
                format!(
                    "Only this machine's owner can read {0} through it. The owner can share read-only review data in {0}'s settings.",
                    self.forge.name()
                ),
            ));
        }
        if link_preview {
            let value =
                github_preview::read(&self.program, &req.params, &req.workspace, is_owner).await?;
            return Ok(CallResponse::json(value));
        }
        let value = self
            .review_requests(ctx, &req.workspace, &session_id, config)
            .await;
        Ok(CallResponse::json(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_https_ssh_and_scp_remotes() {
        assert_eq!(
            parse_remote("https://github.com/org/repo.git"),
            Some(("github.com".into(), "org/repo".into()))
        );
        assert_eq!(
            parse_remote("git@gitlab.example.com:group/sub/repo.git"),
            Some(("gitlab.example.com".into(), "group/sub/repo".into()))
        );
        assert_eq!(parse_remote("/local/path/repo"), None);
    }

    #[test]
    fn recognizes_created_pr_and_mr_urls() {
        let gh_hosts = vec!["github.com".into()];
        let out = created_by(
            Forge::GitHub,
            "git push -u origin feat && gh pr create --title test",
            "https://github.com/acme/app/pull/42\n",
            &gh_hosts,
        )
        .unwrap();
        assert_eq!(out.number, 42);
        assert_eq!(out.project, "acme/app");

        let gl_hosts = vec!["gitlab.com".into()];
        let mr = created_by(
            Forge::GitLab,
            "glab mr create --title test",
            "https://gitlab.com/group/sub/app/-/merge_requests/17\n",
            &gl_hosts,
        )
        .unwrap();
        assert_eq!(mr.number, 17);
        assert_eq!(mr.project, "group/sub/app");
    }

    #[test]
    fn extracts_deduplicated_issue_numbers() {
        assert_eq!(
            extract_issue_numbers("Fixes #12 and relates to (#45) and #12 and #007"),
            vec![12, 45]
        );
    }
}
