//! Native read-only endpoint for the GitHub plugin's chat link previews.

use std::ffi::OsStr;
use std::time::Duration;

use cadre_plugin_sdk::PluginError;
use serde_json::{json, Value};

use crate::{first_line, parse_remote, run, GIT_TIMEOUT};

const HOST: &str = "github.com";
const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Issue,
    Pull,
    Commit,
}

struct Target<'a> {
    owner: &'a str,
    repo: &'a str,
    kind: Kind,
    id: &'a str,
}

impl<'a> Target<'a> {
    fn parse(href: &'a str) -> Option<Self> {
        let mut parts = href.strip_prefix("https://github.com/")?.split('/');
        let (owner, repo, item, id) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some()
            || !(1..=39).contains(&owner.len())
            || !(1..=100).contains(&repo.len())
            || !owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            || !repo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            || matches!(repo, "." | "..")
        {
            return None;
        }
        let kind = match item {
            "issues" => Kind::Issue,
            "pull" => Kind::Pull,
            "commit" => Kind::Commit,
            _ => return None,
        };
        let valid_id = if kind == Kind::Commit {
            (7..=40).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())
        } else {
            (1..=12).contains(&id.len())
                && !id.starts_with('0')
                && id.bytes().all(|b| b.is_ascii_digit())
        };
        valid_id.then_some(Self {
            owner,
            repo,
            kind,
            id,
        })
    }

    fn endpoint(&self) -> String {
        let route = match self.kind {
            Kind::Issue => "issues",
            Kind::Pull => "pulls",
            Kind::Commit => "commits",
        };
        format!("repos/{}/{}/{}/{}", self.owner, self.repo, route, self.id)
    }
}

fn text(value: &Value, pointer: &str, length: usize) -> Option<String> {
    let text = value.pointer(pointer)?.as_str()?.trim();
    (!text.is_empty()).then(|| {
        let mut out: String = text.chars().take(length).collect();
        if out.len() < text.len() {
            out.push('\u{2026}');
        }
        out
    })
}

fn preview(value: &Value, kind: Kind) -> Option<Value> {
    if kind == Kind::Commit {
        let message = value.pointer("/commit/message")?.as_str()?;
        let (title, body) = message.split_once('\n').unwrap_or((message, ""));
        let copy = json!({ "title": title, "body": body });
        return Some(json!({
            "title": text(&copy, "/title", 250)?,
            "summary": text(&copy, "/body", 400),
            "author": text(value, "/author/login", 80).or_else(|| text(value, "/commit/author/name", 80)),
        }));
    }
    let state = match (
        value["state"].as_str(),
        value["merged"].as_bool(),
        value["draft"].as_bool(),
    ) {
        (_, Some(true), _) => Some("merged"),
        (Some("closed"), _, _) => Some("closed"),
        (Some("open"), _, Some(true)) => Some("draft"),
        (Some("open"), _, _) => Some("open"),
        _ => None,
    };
    Some(json!({
        "title": text(value, "/title", 250)?,
        "summary": text(value, "/body", 400),
        "author": text(value, "/user/login", 80),
        "state": state,
    }))
}

pub(crate) async fn read(
    program: &OsStr,
    params: &Value,
    root: &str,
    owner: bool,
) -> Result<Value, PluginError> {
    let target = params
        .get("url")
        .and_then(Value::as_str)
        .and_then(Target::parse)
        .ok_or_else(|| {
            PluginError::new(
                "INVALID_TARGET",
                "Not a GitHub issue, pull request or commit URL.",
            )
        })?;
    if !owner {
        let origin = run(
            "git".as_ref(),
            &["remote", "get-url", "origin"],
            Some(root),
            GIT_TIMEOUT,
        )
        .await
        .ok()
        .filter(|out| out.ok)
        .and_then(|out| parse_remote(first_line(&out.stdout)));
        if !origin.is_some_and(|(host, project)| {
            host == HOST
                && project.eq_ignore_ascii_case(&format!("{}/{}", target.owner, target.repo))
        }) {
            return Err(PluginError::new(
                "outside-repository",
                "This link is outside the chat's shared repository.",
            ));
        }
    }
    let endpoint = target.endpoint();
    let unavailable =
        || PluginError::new("PREVIEW_UNAVAILABLE", "GitHub did not return a preview.");
    let output = run(
        program,
        &["api", "--hostname", HOST, "--method", "GET", &endpoint],
        None,
        TIMEOUT,
    )
    .await
    .map_err(|_| unavailable())?;
    if !output.ok {
        return Err(unavailable());
    }
    let value = serde_json::from_str(&output.stdout).map_err(|_| unavailable())?;
    preview(&value, target.kind).ok_or_else(unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_item_paths_and_builds_read_endpoints() {
        for (url, endpoint) in [
            ("https://github.com/o/r/issues/17", "repos/o/r/issues/17"),
            ("https://github.com/o/r/pull/18", "repos/o/r/pulls/18"),
            (
                "https://github.com/o/r/commit/aa123bc",
                "repos/o/r/commits/aa123bc",
            ),
        ] {
            assert_eq!(Target::parse(url).unwrap().endpoint(), endpoint);
        }
        for url in [
            "http://github.com/o/r/issues/1",
            "https://github.com.evil.example/o/r/pull/1",
            "https://github.com@evil.example/o/r/pull/1",
            "https://github.com/o/r/commit/HEAD",
            "https://github.com/o/%2e%2e/issues/1",
            "https://github.com/o/r/pull/1?foo=bar",
            "https://github.com/o/r/pull/1/files",
        ] {
            assert!(Target::parse(url).is_none(), "{url}");
        }
    }

    #[test]
    fn extracts_only_plain_text_metadata() {
        let pull = json!({ "title": "Change", "body": "body", "state": "closed", "merged": true, "user": {"login": "author", "private": "ignored"} });
        assert_eq!(
            preview(&pull, Kind::Pull),
            Some(
                json!({"title": "Change", "summary": "body", "author": "author", "state": "merged"})
            )
        );
        let commit = json!({ "commit": { "message": "First line\n\nDescription", "author": { "name": "Name", "email": "ignored" }}, "files": [1, 2] });
        assert_eq!(
            preview(&commit, Kind::Commit),
            Some(json!({"title": "First line", "summary": "Description", "author": "Name"}))
        );
    }
}
