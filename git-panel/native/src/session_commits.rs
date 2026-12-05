//! Session commit attribution parsed from normalized `cadre.history` session events.

use std::collections::{HashMap, HashSet, VecDeque};

use cadre_protocol::generated::{EventKind, SessionHistoryEvent};

/// The most shas one read reports. A session that made more commits than this keeps the newest.
pub const MAX_SHAS: usize = 200;

/// The most summary-shaped lines one tool result is read for.
const MAX_LINES_PER_RESULT: usize = 500;

const _: () = assert!(MAX_LINES_PER_RESULT > MAX_SHAS);

/// What a session's transcript says about the commits it made.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionEvidence {
    pub shas: Vec<String>,
    pub complete: bool,
}

/// Extract commit shas printed by this session's history-writing git tool calls.
#[must_use]
pub fn committed_shas(events: &[SessionHistoryEvent]) -> (Vec<String>, bool) {
    let mut pending = HashMap::new();
    let mut seen = HashSet::new();
    let mut shas: VecDeque<String> = VecDeque::new();
    let mut exhaustive = true;

    let mut record = |command: &str, data: &serde_json::Value, needs_verdict: bool| {
        let output = data
            .get("output")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let (mut found, mut whole_result) = summary_shas(output);
        if needs_verdict
            && data
                .get("isError")
                .and_then(serde_json::Value::as_bool)
                .is_none()
            && data
                .get("exitCode")
                .and_then(serde_json::Value::as_i64)
                .is_none()
        {
            exhaustive = false;
            return;
        }
        if data.get("isError") == Some(&serde_json::Value::Bool(true))
            || data
                .get("exitCode")
                .and_then(serde_json::Value::as_i64)
                .is_some_and(|code| code != 0)
            || output.lines().any(|line| {
                line.strip_prefix("Process exited with code ")
                    .and_then(|code| code.trim().parse::<i64>().ok())
                    .is_some_and(|code| code != 0)
            })
        {
            exhaustive &= found.is_empty() && whole_result;
            let Some(before_failure) = output_before_failed_push(command, output) else {
                return;
            };
            (found, whole_result) = summary_shas(before_failure);
        }
        exhaustive &= whole_result;
        for sha in found {
            if seen.insert(sha.clone()) {
                shas.push_back(sha);
                if shas.len() > MAX_SHAS {
                    shas.pop_front();
                    exhaustive = false;
                }
            }
        }
    };

    for event in events {
        let Some(data) = event.event.data.as_ref() else {
            continue;
        };
        if event.event.kind == EventKind::Status
            && data.get("phase").and_then(serde_json::Value::as_str)
                == Some("codex_command_completed")
        {
            if let Some(detail) = data.get("detail") {
                if let Some(command) = command_of(detail).filter(|command| writes_a_commit(command))
                {
                    record(&command, detail, true);
                }
            }
            continue;
        }
        let Some(id) = data.get("toolCallId").and_then(serde_json::Value::as_str) else {
            continue;
        };
        match event.event.kind {
            EventKind::ToolCall => {
                if let Some(command) = command_of(data).filter(|command| writes_a_commit(command)) {
                    pending.insert(id.to_owned(), command);
                }
            }
            EventKind::ToolResult => {
                if let Some(command) = pending.remove(id) {
                    record(&command, data, false);
                }
            }
            _ => {}
        }
    }
    (shas.into_iter().collect(), exhaustive)
}

fn output_before_failed_push<'a>(command: &str, output: &'a str) -> Option<&'a str> {
    let (before, last) = command
        .rsplit_once([';', '\n'])
        .or_else(|| command.rsplit_once("&&"))?;
    let mut words = last.split_whitespace();
    if words.next() != Some("git") || words.next() != Some("push") || !writes_a_commit(before) {
        return None;
    }
    let mut offset = 0;
    for line in output.split_inclusive('\n').take(MAX_LINES_PER_RESULT) {
        if line.starts_with("fatal: unable to access ")
            || line.starts_with("error: failed to push some refs ")
        {
            return Some(&output[..offset]);
        }
        offset += line.len();
    }
    None
}

fn command_of(data: &serde_json::Value) -> Option<String> {
    let input = data.get("input").unwrap_or(data);
    let command = input.get("command").or_else(|| input.get("cmd"))?;
    match command {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    }
}

#[must_use]
pub fn writes_a_commit(command: &str) -> bool {
    let tokens: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')'))
        .filter(|token| !token.is_empty())
        .collect();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        i += 1;
        if !(token == "git" || token.ends_with("/git")) {
            continue;
        }
        while i < tokens.len() && tokens[i].starts_with('-') {
            i += if matches!(tokens[i], "-C" | "-c") {
                2
            } else {
                1
            };
        }
        if matches!(tokens.get(i), Some(&("commit" | "cherry-pick" | "revert"))) {
            let rest = &tokens[i + 1..];
            if !rest
                .iter()
                .take_while(|t| **t != "git")
                .any(|t| *t == "--dry-run")
            {
                return true;
            }
        }
    }
    false
}

#[must_use]
pub fn summary_shas(output: &str) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    let lines: Vec<&str> = output.lines().collect();
    let whole = lines.len() <= MAX_LINES_PER_RESULT;
    for line in lines.into_iter().take(MAX_LINES_PER_RESULT) {
        let Some(rest) = line.trim_start().strip_prefix('[') else {
            continue;
        };
        let Some((inside, _)) = rest.split_once(']') else {
            continue;
        };
        let mut words = inside.split_whitespace();
        let Some(last) = words.next_back() else {
            continue;
        };
        if words.next().is_none() {
            continue;
        }
        let hex = last.len() >= 7
            && last.len() <= 40
            && last
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if hex {
            out.push(last.to_owned());
        }
    }
    (out, whole)
}
