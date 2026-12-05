//! Per-file Git status (`cadre.vcsStatusProvider@1` `fileStatus`), native Rust port of
//! `plugins/git-panel/status.mjs`.

use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FileStatusRow {
    pub path: String,
    pub status: &'static str,
}

#[must_use]
pub fn status_of(xy: &str) -> &'static str {
    if xy == "??" {
        return "untracked";
    }
    if xy == "!!" {
        return "ignored";
    }
    if matches!(xy, "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU") {
        return "conflicted";
    }
    let mut chars = xy.chars();
    let x = chars.next().unwrap_or(' ');
    let y = chars.next().unwrap_or(' ');
    if x == 'R' || y == 'R' {
        return "renamed";
    }
    if x == 'A' || x == 'C' || y == 'C' {
        return "added";
    }
    if x == 'D' || y == 'D' {
        return "deleted";
    }
    if matches!(x, 'M' | 'T') || matches!(y, 'M' | 'T') {
        return "modified";
    }
    "clean"
}

#[must_use]
pub fn parse_status_z(output: &str) -> Vec<FileStatusRow> {
    let fields: Vec<&str> = output.split('\0').collect();
    let mut files = Vec::new();
    let mut i = 0;
    while i < fields.len() {
        let field = fields[i];
        i += 1;
        if field.len() < 4 {
            continue;
        }
        let xy = &field[..2];
        let path = &field[3..];
        if xy.contains('R') || xy.contains('C') {
            i += 1;
        }
        let status = status_of(xy);
        if status != "clean" {
            files.push(FileStatusRow {
                path: path.to_owned(),
                status,
            });
        }
    }
    files
}

#[must_use]
pub fn relative_to(files: Vec<FileStatusRow>, prefix: &str) -> Vec<FileStatusRow> {
    if prefix.is_empty() {
        return files;
    }
    files
        .into_iter()
        .filter_map(|row| {
            let stripped = row.path.strip_prefix(prefix)?.to_owned();
            Some(FileStatusRow {
                path: stripped,
                status: row.status,
            })
        })
        .collect()
}

async fn run_git(root: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = cadre_process::tokio_command("git");
    cmd.arg("-C").arg(root).args(args);
    cmd.kill_on_drop(true);
    let output = tokio::time::timeout(TIMEOUT, cmd.output())
        .await
        .map_err(|_| "git status timed out".to_owned())?
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("git exited with {}", output.status)
        } else {
            stderr
        });
    }
    if output.stdout.len() > MAX_OUTPUT_BYTES {
        return Err("git status output exceeded 32 MiB buffer limit".to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub async fn file_status(root: &str, ignored: bool) -> Value {
    let Ok(inside) = run_git(root, &["rev-parse", "--is-inside-work-tree"]).await else {
        return json!({ "applies": false });
    };
    if inside.trim() != "true" {
        return json!({ "applies": false });
    }
    let Ok(prefix) = run_git(root, &["rev-parse", "--show-prefix"]).await else {
        return json!({ "applies": false });
    };
    let prefix = prefix.trim();

    let mut args = vec!["status", "--porcelain=v1", "-z", "--untracked-files=all"];
    if ignored {
        args.push("--ignored=matching");
    }
    args.push("--");
    args.push(".");
    match run_git(root, &args).await {
        Ok(output) => {
            let files = relative_to(parse_status_z(&output), prefix);
            json!({ "applies": true, "files": files })
        }
        Err(error) => json!({ "applies": true, "error": error }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_porcelain_v1_codes_matching_js_contract() {
        assert_eq!(status_of("??"), "untracked");
        assert_eq!(status_of("!!"), "ignored");
        assert_eq!(status_of("UU"), "conflicted");
        assert_eq!(status_of("R "), "renamed");
        assert_eq!(status_of("AM"), "added");
        assert_eq!(status_of(" D"), "deleted");
        assert_eq!(status_of(" M"), "modified");
        assert_eq!(status_of("  "), "clean");
    }

    #[test]
    fn parses_nul_separated_status_and_skips_rename_source() {
        let raw = " M src/app.rs\0R  src/new.rs\0src/old.rs\0?? notes.txt\0";
        let rows = parse_status_z(raw);
        assert_eq!(
            rows,
            vec![
                FileStatusRow {
                    path: "src/app.rs".into(),
                    status: "modified",
                },
                FileStatusRow {
                    path: "src/new.rs".into(),
                    status: "renamed",
                },
                FileStatusRow {
                    path: "notes.txt".into(),
                    status: "untracked",
                },
            ]
        );
        let scoped = relative_to(rows, "src/");
        assert_eq!(scoped.len(), 2);
        assert_eq!(scoped[0].path, "app.rs");
        assert_eq!(scoped[1].path, "new.rs");
    }
}
