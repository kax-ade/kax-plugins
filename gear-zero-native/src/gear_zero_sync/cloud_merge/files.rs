//! Three explicit private trees; the user's Git directory is never involved.
use super::super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

const TEXT_BYTES: u64 = 2 * 1024 * 1024;

fn map(files: Vec<project::File>) -> BTreeMap<String, project::File> {
    files
        .into_iter()
        .map(|file| (file.path.to_lowercase(), file))
        .collect()
}

fn content(file: Option<&project::File>) -> Option<(&str, &str)> {
    file.map(|file| (file.sha256.as_str(), file.mode.as_str()))
}

fn remove(root: &Path, path: &str) -> Result<()> {
    let target = root.join(path);
    if target.is_file() {
        std::fs::remove_file(target).map_err(project::io)?;
    }
    Ok(())
}

fn put(root: &Path, path: &str, bytes: &[u8], mode: &str) -> Result<()> {
    project::safe(path)?;
    let target = root.join(path);
    std::fs::create_dir_all(target.parent().unwrap()).map_err(project::io)?;
    std::fs::write(&target, bytes).map_err(project::io)?;
    project::set_mode(&target, mode)
}

async fn text_merge(base: &Path, local: &Path, cloud: &Path) -> Result<Option<(Vec<u8>, bool)>> {
    let mut command = cadre_process::tokio_command("git");
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    for (key, _) in std::env::vars().filter(|(key, _)| key.starts_with("GIT_")) {
        command.env_remove(key);
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "merge-file",
            "--stdout",
            "--diff3",
            "-L",
            "Local folder",
            "-L",
            "Common base",
            "-L",
            "Gear Zero",
        ])
        .arg(local)
        .arg(base)
        .arg(cloud)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(10), command.output())
        .await
        .map_err(|_| {
            fail(
                "MERGE_TIMEOUT",
                "Text merge exceeded its deadline; the project is unchanged.",
            )
        })?
        .map_err(project::io)?;
    match output.status.code() {
        Some(0) => Ok(Some((output.stdout, false))),
        Some(1..=127)
            if !output.stdout.is_empty() && output.stdout.len() <= 3 * TEXT_BYTES as usize =>
        {
            Ok(Some((output.stdout, true)))
        }
        _ => Ok(None),
    }
}

pub(super) async fn merge(
    base: &Path,
    local: &Path,
    cloud: &Path,
    merged: &Path,
    build: &project::Build,
    source_paths: &BTreeSet<String>,
    rules: &ignore::Rules,
) -> Result<Vec<String>> {
    let before = map(project::scan_scoped_strict(
        base,
        build,
        false,
        source_paths,
        rules,
    )?);
    let left = map(project::scan_scoped_strict(
        local,
        build,
        false,
        source_paths,
        rules,
    )?);
    let right = map(project::scan_scoped_strict(
        cloud,
        build,
        false,
        source_paths,
        rules,
    )?);
    let mut parents = BTreeMap::new();
    for file in left.values().chain(right.values()) {
        let mut parent = file.path.as_str();
        while let Some((path, _)) = parent.rsplit_once('/') {
            if parents
                .insert(path.to_lowercase(), path.to_owned())
                .is_some_and(|old| old != path)
            {
                return Err(fail("CASE_COLLISION", "Folder names differ only by case across source versions. Rename the folder consistently before merging."));
            }
            parent = path;
        }
    }
    project::copy_snapshot(local, merged, &left.values().cloned().collect::<Vec<_>>())?;
    let mut conflicts = BTreeSet::new();
    // A path which is a file on one side and a directory on the other needs a
    // whole-tree choice. Never let an iteration overwrite one of its children.
    for (cloud_key, cloud_file) in &right {
        if content(Some(cloud_file)) == content(before.get(cloud_key)) {
            continue;
        }
        let prefix = format!("{cloud_key}/");
        if left
            .range(prefix.clone()..)
            .next()
            .is_some_and(|(key, _)| key.starts_with(&prefix))
        {
            conflicts.insert(cloud_file.path.clone());
        }
        let mut ancestor = cloud_key.as_str();
        while let Some((parent, _)) = ancestor.rsplit_once('/') {
            if let Some(local_file) = left.get(parent) {
                conflicts.insert(local_file.path.clone());
                break;
            }
            ancestor = parent;
        }
    }
    for (key, base_file) in &before {
        if !right.contains_key(key) && key.starts_with("references/") {
            continue;
        }
        let prefix = format!("{key}/");
        let has_descendants = |tree: &BTreeMap<String, project::File>| {
            tree.range(prefix.clone()..)
                .next()
                .is_some_and(|(name, _)| name.starts_with(&prefix))
        };
        if !right.contains_key(key) && !has_descendants(&right) && has_descendants(&left) {
            conflicts.insert(base_file.path.clone());
        }
        if !right.contains_key(key) {
            // Deleting a base child also conflicts with a local file replacing
            // one of its directories. Keep that whole local subtree for review.
            let mut ancestor = key.as_str();
            while let Some((parent, _)) = ancestor.rsplit_once('/') {
                if let Some(local_file) = left.get(parent) {
                    if content(Some(local_file)) != content(right.get(parent)) {
                        conflicts.insert(local_file.path.clone());
                    }
                    break;
                }
                ancestor = parent;
            }
        }
    }
    let all: BTreeSet<_> = before
        .keys()
        .chain(left.keys())
        .chain(right.keys())
        .cloned()
        .collect();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    for key in all {
        if tokio::time::Instant::now() >= deadline {
            return Err(fail(
                "MERGE_TIMEOUT",
                "Merge preparation exceeded its deadline; the project is unchanged.",
            ));
        }
        let (base_file, local_file, cloud_file) =
            (before.get(&key), left.get(&key), right.get(&key));
        let local_rename = local_file
            .zip(base_file)
            .is_some_and(|(file, base)| file.path != base.path);
        let cloud_rename = cloud_file
            .zip(base_file)
            .is_some_and(|(file, base)| file.path != base.path);
        let chosen = if local_rename && !cloud_rename {
            local_file.unwrap()
        } else {
            cloud_file.or(local_file).or(base_file).unwrap()
        };
        if cloud_file.is_none() && key.starts_with("references/") {
            continue;
        }
        if cloud_file.is_none() && local_rename || local_file.is_none() && cloud_rename {
            conflicts.insert(chosen.path.clone());
            continue;
        }
        if let (Some(local_file), Some(cloud_file)) = (local_file, cloud_file) {
            if local_file.path != cloud_file.path
                && (base_file.is_none() || local_rename && cloud_rename)
            {
                conflicts.insert(local_file.path.clone());
                continue;
            }
        }
        if ignore::is_rule_file(&chosen.path) {
            if let Some(file) = local_file {
                remove(merged, &file.path)?;
            }
            continue;
        }
        if conflicts.iter().any(|path| {
            key == path.to_lowercase() || key.starts_with(&format!("{}/", path.to_lowercase()))
        }) {
            continue;
        }
        if let Some(local_file) = local_file {
            if local_file.path != chosen.path
                && local_file.path.rsplit_once('/').map(|(p, _)| p)
                    == chosen.path.rsplit_once('/').map(|(p, _)| p)
            {
                let temporary =
                    merged.join(format!(".cadre-case-{}", uuid::Uuid::new_v4().simple()));
                std::fs::rename(merged.join(&local_file.path), &temporary).map_err(project::io)?;
                std::fs::rename(temporary, merged.join(&chosen.path)).map_err(project::io)?;
            }
        }
        if content(base_file) == content(cloud_file) || content(local_file) == content(cloud_file) {
            continue;
        }
        if cloud_file.is_none() && key.starts_with("references/") {
            continue;
        }
        if content(local_file) == content(base_file) {
            if let Some(file) = local_file {
                remove(merged, &file.path)?;
                if let Some(cloud_file) = cloud_file {
                    remove(merged, &cloud_file.path)?;
                }
            }
            if let Some(file) = cloud_file {
                put(
                    merged,
                    &chosen.path,
                    &std::fs::read(cloud.join(&file.path)).map_err(project::io)?,
                    &file.mode,
                )?;
            }
            continue;
        }
        if let (Some(base_file), Some(local_file), Some(cloud_file)) =
            (base_file, local_file, cloud_file)
        {
            let mode = if local_file.mode == base_file.mode {
                &cloud_file.mode
            } else {
                &local_file.mode
            };
            if [base_file, local_file, cloud_file]
                .iter()
                .all(|file| file.size <= TEXT_BYTES)
            {
                let b = std::fs::read(base.join(&base_file.path)).map_err(project::io)?;
                let l = std::fs::read(local.join(&local_file.path)).map_err(project::io)?;
                let r = std::fs::read(cloud.join(&cloud_file.path)).map_err(project::io)?;
                if !b.contains(&0) && !l.contains(&0) && !r.contains(&0) {
                    if let (Ok(b), Ok(l), Ok(r)) = (
                        std::str::from_utf8(&b),
                        std::str::from_utf8(&l),
                        std::str::from_utf8(&r),
                    ) {
                        let values =
                            matches!(key.as_str(), "data/values.json" | "public/data/values.json")
                                .then(|| super::values::merge(b, l, r))
                                .flatten();
                        if let Some(bytes) = values {
                            remove(merged, &local_file.path)?;
                            put(merged, &chosen.path, bytes.as_bytes(), mode)?;
                            continue;
                        }
                        if let Some((bytes, conflicted)) = text_merge(
                            &base.join(&base_file.path),
                            &local.join(&local_file.path),
                            &cloud.join(&cloud_file.path),
                        )
                        .await?
                        {
                            remove(merged, &local_file.path)?;
                            put(merged, &chosen.path, &bytes, mode)?;
                            if conflicted {
                                conflicts.insert(chosen.path.clone());
                            }
                            continue;
                        }
                    }
                }
            }
        }
        // Binary, add/add and delete/modify keep local bytes in the private
        // result until an explicit choice. No local file has been touched.
        conflicts.insert(chosen.path.clone());
    }
    rules.write(merged)?;
    Ok(conflicts.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put_test(root: &Path, name: &str, bytes: &[u8]) {
        put(root, name, bytes, "100644").unwrap();
    }

    #[tokio::test]
    async fn real_git_joins_disjoint_edits_and_keeps_reference_deletions_local() {
        let temp = tempfile::tempdir().unwrap();
        let [base, local, cloud, merged] =
            ["base", "local", "cloud", "merged"].map(|name| temp.path().join(name));
        for root in [&base, &local, &cloud] {
            put_test(root, "game.js", b"one\ntwo\nthree\nfour\nfive\n");
        }
        put_test(&base, "references/prompt.png", b"reference");
        put_test(&local, "references/prompt.png", b"reference");
        put_test(&local, "game.js", b"local\ntwo\nthree\nfour\nfive\n");
        put_test(&cloud, "game.js", b"one\ntwo\nthree\nfour\ncloud\n");
        let build = project::Build {
            kind: "static".into(),
            output_dir: ".".into(),
        };
        assert!(merge(
            &base,
            &local,
            &cloud,
            &merged,
            &build,
            &BTreeSet::new(),
            &ignore::Rules::default()
        )
        .await
        .unwrap()
        .is_empty());
        assert_eq!(
            std::fs::read(merged.join("game.js")).unwrap(),
            b"local\ntwo\nthree\nfour\ncloud\n"
        );
        assert_eq!(
            std::fs::read(merged.join("references/prompt.png")).unwrap(),
            b"reference"
        );
        assert_eq!(
            std::fs::read(local.join("game.js")).unwrap(),
            b"local\ntwo\nthree\nfour\nfive\n"
        );
    }

    #[tokio::test]
    async fn binary_delete_and_tree_conflicts_preserve_local_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let [base, local, cloud, merged] =
            ["base", "local", "cloud", "merged"].map(|name| temp.path().join(name));
        for root in [&base, &local, &cloud] {
            std::fs::create_dir_all(root).unwrap();
        }
        put_test(&base, "image.png", b"\0base");
        put_test(&local, "image.png", b"\0local");
        put_test(&cloud, "image.png", b"\0cloud");
        put_test(&base, "deleted.txt", b"base");
        put_test(&local, "deleted.txt", b"local");
        put_test(&base, "removed-file", b"base file");
        put_test(&local, "removed-file/child.txt", b"local replacement");
        put_test(&base, "deleted-tree/child.txt", b"base child");
        put_test(&local, "deleted-tree", b"local replacement file");
        put_test(&local, "tree/child.txt", b"child");
        put_test(&cloud, "tree", b"file");
        let build = project::Build {
            kind: "static".into(),
            output_dir: ".".into(),
        };
        let conflicts = merge(
            &base,
            &local,
            &cloud,
            &merged,
            &build,
            &BTreeSet::new(),
            &ignore::Rules::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            conflicts,
            vec![
                "deleted-tree",
                "deleted.txt",
                "image.png",
                "removed-file",
                "tree"
            ]
        );
        assert_eq!(
            std::fs::read(merged.join("deleted-tree")).unwrap(),
            b"local replacement file"
        );
        assert_eq!(std::fs::read(merged.join("image.png")).unwrap(), b"\0local");
        assert_eq!(
            std::fs::read(merged.join("tree/child.txt")).unwrap(),
            b"child"
        );
    }

    #[tokio::test]
    async fn unchanged_cloud_tree_allows_a_local_replacement_file() {
        let temp = tempfile::tempdir().unwrap();
        let [base, local, cloud, merged] =
            ["base", "local", "cloud", "merged"].map(|name| temp.path().join(name));
        put_test(&base, "tree/child.txt", b"base child");
        put_test(&cloud, "tree/child.txt", b"base child");
        put_test(&local, "tree", b"local replacement file");
        let build = project::Build {
            kind: "static".into(),
            output_dir: ".".into(),
        };
        assert!(merge(
            &base,
            &local,
            &cloud,
            &merged,
            &build,
            &BTreeSet::new(),
            &ignore::Rules::default(),
        )
        .await
        .unwrap()
        .is_empty());
        assert_eq!(
            std::fs::read(merged.join("tree")).unwrap(),
            b"local replacement file"
        );
    }

    #[tokio::test]
    async fn identical_local_and_cloud_replacement_files_do_not_conflict() {
        let temp = tempfile::tempdir().unwrap();
        let [base, local, cloud, merged] =
            ["base", "local", "cloud", "merged"].map(|name| temp.path().join(name));
        put_test(&base, "tree/child.txt", b"base child");
        put_test(&local, "tree", b"same replacement file");
        put_test(&cloud, "tree", b"same replacement file");
        let build = project::Build {
            kind: "static".into(),
            output_dir: ".".into(),
        };
        assert!(merge(
            &base,
            &local,
            &cloud,
            &merged,
            &build,
            &BTreeSet::new(),
            &ignore::Rules::default(),
        )
        .await
        .unwrap()
        .is_empty());
        assert_eq!(
            std::fs::read(merged.join("tree")).unwrap(),
            b"same replacement file"
        );
    }

    #[tokio::test]
    async fn cloud_reference_deletions_keep_local_structural_replacements() {
        let temp = tempfile::tempdir().unwrap();
        let [base, local, cloud, merged] =
            ["base", "local", "cloud", "merged"].map(|name| temp.path().join(name));
        std::fs::create_dir_all(&cloud).unwrap();
        put_test(&base, "references/tree/child.txt", b"base child");
        put_test(&local, "references/tree", b"local replacement file");
        put_test(&base, "references/file", b"base file");
        put_test(
            &local,
            "references/file/child.txt",
            b"local replacement child",
        );
        let build = project::Build {
            kind: "static".into(),
            output_dir: ".".into(),
        };
        assert!(merge(
            &base,
            &local,
            &cloud,
            &merged,
            &build,
            &BTreeSet::new(),
            &ignore::Rules::default(),
        )
        .await
        .unwrap()
        .is_empty());
        for path in ["references/tree", "references/file/child.txt"] {
            assert_eq!(
                std::fs::read(merged.join(path)).unwrap(),
                std::fs::read(local.join(path)).unwrap()
            );
        }
    }
}

#[cfg(all(test, unix))]
mod mode_tests {
    use super::*;
    #[tokio::test]
    async fn remote_executable_bit_and_local_text_edit_are_both_retained() {
        let temp = tempfile::tempdir().unwrap();
        let [base, local, cloud, merged] =
            ["base", "local", "cloud", "merged"].map(|name| temp.path().join(name));
        put(&base, "run.sh", b"base\n", "100644").unwrap();
        put(&local, "run.sh", b"local\n", "100644").unwrap();
        put(&cloud, "run.sh", b"base\n", "100755").unwrap();
        let build = project::Build {
            kind: "static".into(),
            output_dir: ".".into(),
        };
        assert!(merge(
            &base,
            &local,
            &cloud,
            &merged,
            &build,
            &BTreeSet::new(),
            &ignore::Rules::default()
        )
        .await
        .unwrap()
        .is_empty());
        assert_eq!(std::fs::read(merged.join("run.sh")).unwrap(), b"local\n");
        assert_eq!(
            project::scan_scoped_strict(
                &merged,
                &build,
                false,
                &BTreeSet::new(),
                &ignore::Rules::default()
            )
            .unwrap()[0]
                .mode,
            "100755"
        );
    }
}

#[cfg(test)]
mod case_tests {
    use super::*;
    #[tokio::test]
    async fn independent_local_and_cloud_case_renames_survive_the_other_sides_content_edit() {
        for side in ["local", "cloud"] {
            let temp = tempfile::tempdir().unwrap();
            let [base, local, cloud, merged] =
                ["base", "local", "cloud", "merged"].map(|name| temp.path().join(name));
            put(&base, "Game.js", b"base\n", "100644").unwrap();
            put(
                &local,
                if side == "local" {
                    "game.js"
                } else {
                    "Game.js"
                },
                if side == "local" {
                    b"base\n"
                } else {
                    b"local\n"
                },
                "100644",
            )
            .unwrap();
            put(
                &cloud,
                if side == "cloud" {
                    "game.js"
                } else {
                    "Game.js"
                },
                if side == "cloud" {
                    b"base\n"
                } else {
                    b"cloud\n"
                },
                "100644",
            )
            .unwrap();
            let build = project::Build {
                kind: "static".into(),
                output_dir: ".".into(),
            };
            assert!(merge(
                &base,
                &local,
                &cloud,
                &merged,
                &build,
                &BTreeSet::new(),
                &ignore::Rules::default()
            )
            .await
            .unwrap()
            .is_empty());
            let files = project::scan_scoped_strict(
                &merged,
                &build,
                false,
                &BTreeSet::new(),
                &ignore::Rules::default(),
            )
            .unwrap();
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].path, "game.js");
            assert_eq!(
                std::fs::read(merged.join("game.js")).unwrap(),
                if side == "local" {
                    b"cloud\n".as_slice()
                } else {
                    b"local\n".as_slice()
                }
            );
        }
    }
}
