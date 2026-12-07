use super::*;
fn root() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("dist")).unwrap();
    std::fs::write(
        root.path().join("dist/index.html"),
        "<script src='game.js'></script>",
    )
    .unwrap();
    root
}
fn capture(root: &tempfile::TempDir) -> io::Result<Archive> {
    Archive::create(
        &open_directory(root.path())?,
        "dist",
        &AtomicBool::new(false),
    )
}

#[cfg(windows)]
fn create_junction(link: &Path, target: &Path) {
    let status = cadre_process::command("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            link.to_str().unwrap(),
            target.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(status.success(), "mklink /J failed");
}
#[test]
fn reviewed_zip_keeps_exact_runtime_bytes_and_names_held_back_entries() {
    let root = root();
    let dist = root.path().join("dist");
    for name in ["game.js", "data.json", "sprite.png", "engine.wasm"] {
        std::fs::write(dist.join(name), format!("runtime:{name}")).unwrap();
    }
    std::fs::write(dist.join(".env"), "private").unwrap();
    std::fs::write(dist.join("game.js.map"), "source map").unwrap();
    std::fs::create_dir(dist.join("references")).unwrap();
    std::fs::write(
        dist.join("references/private.txt"),
        "private source reference",
    )
    .unwrap();
    let archive = capture(&root).unwrap();
    assert_eq!(archive.review.included.len(), 5);
    assert_eq!(
        archive
            .review
            .excluded
            .iter()
            .map(|e| e.path.as_str())
            .collect::<Vec<_>>(),
        vec![".env", "game.js.map", "references"]
    );
    assert_eq!(
        archive
            .review
            .excluded
            .iter()
            .find(|e| e.path == "references")
            .unwrap()
            .bytes,
        None
    );
    assert_eq!(
        archive.review.zip_bytes,
        archive.file.metadata().unwrap().len()
    );
    std::fs::write(dist.join("game.js"), "changed after review").unwrap();
    let mut zip = zip::ZipArchive::new(archive.file).unwrap();
    let mut game = String::new();
    zip.by_name("game.js")
        .unwrap()
        .read_to_string(&mut game)
        .unwrap();
    assert_eq!(game, "runtime:game.js");
    assert!(zip.by_name(".env").is_err());
    assert!(zip.by_name("game.js.map").is_err());
    assert!(zip.by_name("references/private.txt").is_err());
    assert_eq!(
        std::fs::read_to_string(dist.join("references/private.txt")).unwrap(),
        "private source reference"
    );
}
#[test]
fn vendored_runtime_libraries_are_public_output_not_source_directories() {
    let root = root();
    let dir = root.path().join("dist/vendor");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("three.js"), "export const THREE = {};").unwrap();
    std::fs::write(dir.join("LICENSE.txt"), "library license").unwrap();
    let archive = capture(&root).unwrap();
    assert!(archive
        .review
        .included
        .iter()
        .any(|e| e.path == "vendor/three.js"));
    assert!(archive
        .review
        .included
        .iter()
        .any(|e| e.path == "vendor/LICENSE.txt"));
}
#[test]
fn refuses_missing_entry_traversal_symlink_hardlink_and_case_collisions() {
    let root = root();
    let dist = root.path().join("dist");
    assert!(Archive::create(
        &open_directory(root.path()).unwrap(),
        "../dist",
        &AtomicBool::new(false)
    )
    .is_err());
    std::fs::rename(dist.join("index.html"), dist.join("INDEX.HTML")).unwrap();
    assert!(capture(&root).is_err());
    std::fs::rename(dist.join("INDEX.HTML"), dist.join("index.html")).unwrap();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        std::os::unix::fs::symlink("/etc/passwd", dist.join("bad.txt")).unwrap();
        assert!(capture(&root).is_err());
        std::fs::remove_file(dist.join("bad.txt")).unwrap();
    }
    #[cfg(windows)]
    {
        let outside = tempfile::tempdir().unwrap();
        let link = dist.join("bad-dir");
        create_junction(&link, outside.path());
        assert!(capture(&root).is_err());
        std::fs::remove_dir(&link).unwrap();
    }
    std::fs::hard_link(dist.join("index.html"), dist.join("copy.html")).unwrap();
    assert!(capture(&root).is_err());
    std::fs::remove_file(dist.join("copy.html")).unwrap();
    std::fs::write(dist.join("a.png"), "a").unwrap();
    std::fs::write(dist.join("A.PNG"), "b").unwrap();
    // The test filesystem may itself be case-insensitive. On a sensitive one the collision is refused.
    if std::fs::read_dir(&dist).unwrap().count() == 3 {
        assert!(capture(&root).is_err());
    }
}
#[test]
fn refuses_oversized_sparse_file_cancellation_and_nonportable_name() {
    let root = root();
    let dist = root.path().join("dist");
    let file = File::create(dist.join("large.wasm")).unwrap();
    file.set_len(MAX_FILE + 1).unwrap();
    drop(file);
    assert!(capture(&root).is_err());
    std::fs::remove_file(dist.join("large.wasm")).unwrap();
    assert!(Archive::create(
        &open_directory(root.path()).unwrap(),
        "dist",
        &AtomicBool::new(true)
    )
    .is_err());
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        for bad in ["CON.txt", "COM¹.png"] {
            std::fs::write(dist.join(bad), "bad").unwrap();
            assert!(capture(&root).is_err(), "expected refusal for {bad}");
            std::fs::remove_file(dist.join(bad)).unwrap();
        }
    }
    #[cfg(windows)]
    {
        // Verbatim extended-length prefix bypasses Win32 device-name parsing so NTFS can hold
        // reserved filenames (including superscript COM¹) and prove capture refuses them.
        for bad in ["CON.txt", "COM¹.png"] {
            let bad_path = PathBuf::from(format!(r"\\?\{}\{}", dist.display(), bad));
            std::fs::write(&bad_path, "bad").unwrap();
            assert!(
                std::fs::metadata(&bad_path).is_ok(),
                "fixture {bad} must exist on disk"
            );
            assert!(capture(&root).is_err(), "expected refusal for {bad}");
            std::fs::remove_file(&bad_path).unwrap();
        }
    }
}

#[test]
fn filename_rules_cover_space_suffixed_devices_and_unicode_case_aliases() {
    for name in ["CON .txt", "COM¹ .png", "LPT2 .dat"] {
        assert!(!portable(name), "accepted device alias {name}");
    }
    for (left, right) in [
        ("Σ.js", "ς.js"),
        ("K.png", "k.png"),
        ("ſ.ogg", "S.ogg"),
        ("ß.js", "ẞ.js"),
        ("é.png", "e\u{301}.png"),
        ("I.js", "ı.js"),
    ] {
        assert!(!collision_keys(left).is_disjoint(&collision_keys(right)));
    }
}

#[test]
fn a_pinned_descendant_moved_outside_is_refused_before_enumeration() {
    let root = root();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("dist/sub")).unwrap();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let pinned: DirHandle =
        rustix::fs::open(root.path().join("dist/sub"), DIRECTORY, Mode::empty()).unwrap();
    #[cfg(windows)]
    let pinned: DirHandle = open_directory(&root.path().join("dist/sub")).unwrap();
    let dist_handle = open_directory(&root.path().join("dist")).unwrap();
    let source = kernel_path(&dist_handle).unwrap();
    std::fs::rename(root.path().join("dist/sub"), outside.path().join("moved")).unwrap();
    std::fs::write(outside.path().join("moved/private.json"), "outside data").unwrap();
    let mut file = tempfile::tempfile().unwrap();
    let mut zip = zip::ZipWriter::new(&mut file);
    let cancel = AtomicBool::new(false);
    let mut builder = Builder {
        source,
        #[cfg(windows)]
        source_handle: &dist_handle,
        zip: &mut zip,
        included: Vec::new(),
        excluded: Vec::new(),
        names: BTreeSet::new(),
        raw: 0,
        entries: 0,
        report_bytes: 0,
        cancel: &cancel,
    };
    assert!(builder.visit(&pinned, "sub/", 1).is_err());
    assert!(builder.included.is_empty());
}

#[test]
fn alternate_directory_case_is_accepted_where_the_filesystem_supports_it() {
    let root = root();
    if root.path().join("DIST").exists() {
        let archive = Archive::create(
            &open_directory(root.path()).unwrap(),
            "DIST",
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(archive.review.included[0].path, "index.html");
    }
}
#[test]
fn pinned_root_cannot_be_swapped_for_outside_content() {
    let parent = tempfile::tempdir().unwrap();
    let root = root();
    let pinned = open_directory(root.path()).unwrap();
    std::fs::rename(root.path().join("dist"), parent.path().join("original")).unwrap();
    std::fs::create_dir(parent.path().join("outside")).unwrap();
    std::fs::write(parent.path().join("outside/index.html"), "outside").unwrap();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    std::os::unix::fs::symlink(parent.path().join("outside"), root.path().join("dist")).unwrap();
    #[cfg(windows)]
    create_junction(&root.path().join("dist"), &parent.path().join("outside"));
    assert!(Archive::create(&pinned, "dist", &AtomicBool::new(false)).is_err());
}
