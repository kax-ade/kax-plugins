use super::*;
use rustix::fs::{openat, statat, AtFlags, Mode, OFlags, CWD};
use std::os::unix::fs::symlink;
use std::path::Path;

fn from_path(
    root: &Path,
    directory: &str,
    entry: &str,
    cancelled: &AtomicBool,
) -> io::Result<Capture> {
    Capture::create(&File::open(root)?, directory, entry, cancelled, &|_| Ok(()))
}

fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    std::fs::create_dir(root.path().join("dist")).unwrap();
    std::fs::write(
        root.path().join("dist/index.html"),
        "<script src='./game.js'></script>",
    )
    .unwrap();
    std::fs::write(root.path().join("dist/game.js"), "old game").unwrap();
    root
}

fn capture(root: &Path) -> io::Result<Capture> {
    from_path(root, "dist", "index.html", &AtomicBool::new(false))
}

fn contents(capture: &Capture, path: &str) -> String {
    let mut value = String::new();
    capture
        .open(&capture.assets[path])
        .unwrap()
        .read_to_string(&mut value)
        .unwrap();
    value
}

#[test]
fn running_capture_is_frozen_across_edits_deletes_and_root_replacement() {
    let root = fixture();
    let first = capture(root.path()).unwrap();
    std::fs::write(root.path().join("dist/game.js"), "new game").unwrap();
    let second = capture(root.path()).unwrap();
    assert_ne!(first.info.revision, second.info.revision);
    std::fs::remove_file(root.path().join("dist/game.js")).unwrap();
    std::fs::rename(root.path().join("dist"), root.path().join("old-dist")).unwrap();
    symlink(root.path().join("old-dist"), root.path().join("dist")).unwrap();
    assert_eq!(contents(&first, "game.js"), "old game");
    assert_eq!(contents(&second, "game.js"), "new game");
    assert!(capture(root.path()).is_err());
}

#[test]
fn exact_bytes_entry_selection_and_asset_names_identify_the_capture() {
    let root = fixture();
    let a = capture(root.path()).unwrap();
    let b = capture(root.path()).unwrap();
    assert_eq!(a.info.revision, b.info.revision);
    assert_eq!(a.info.files, 2);
    assert_eq!(a.info.bytes, 41);
    std::fs::rename(
        root.path().join("dist/game.js"),
        root.path().join("dist/renamed.js"),
    )
    .unwrap();
    let c = capture(root.path()).unwrap();
    assert_ne!(a.info.revision, c.info.revision);
    std::fs::write(root.path().join("dist/alternate.html"), "another entry").unwrap();
    let d = from_path(
        root.path(),
        "dist",
        "alternate.html",
        &AtomicBool::new(false),
    )
    .unwrap();
    let e = capture(root.path()).unwrap();
    assert_ne!(d.info.revision, e.info.revision);
}

#[test]
fn hidden_entries_are_excluded_including_git_credentials_and_hidden_links() {
    let root = fixture();
    std::fs::create_dir(root.path().join("dist/.git")).unwrap();
    std::fs::write(root.path().join("dist/.git/config"), "secret").unwrap();
    std::fs::write(root.path().join("dist/.env"), "secret").unwrap();
    symlink("/", root.path().join("dist/.hidden-link")).unwrap();
    let capture = capture(root.path()).unwrap();
    assert_eq!(
        capture.assets.keys().collect::<Vec<_>>(),
        [&"game.js", &"index.html"]
    );
}

#[test]
fn paths_cannot_traverse_or_select_hidden_absolute_or_symlinked_roots() {
    let root = fixture();
    for directory in [
        "",
        "..",
        "dist/..",
        "./dist",
        "/dist",
        "dist//assets",
        "dist\\assets",
        "C:dist",
        ".git",
    ] {
        assert!(
            from_path(
                root.path(),
                directory,
                "index.html",
                &AtomicBool::new(false)
            )
            .is_err(),
            "{directory}"
        );
    }
    for entry in [
        "../index.html",
        "/index.html",
        ".secret.html",
        "index.js",
        "absent.html",
        "index.html\0",
        "a\n.html",
    ] {
        assert!(
            from_path(root.path(), "dist", entry, &AtomicBool::new(false)).is_err(),
            "{entry}"
        );
    }
    symlink("dist", root.path().join("link")).unwrap();
    assert!(from_path(root.path(), "link", "index.html", &AtomicBool::new(false)).is_err());
    assert!(from_path(
        &root.path().join("dist"),
        ".",
        "index.html",
        &AtomicBool::new(false)
    )
    .is_ok());
}

#[test]
fn visible_symlinks_and_hard_links_fail_without_reading_the_target() {
    let root = fixture();
    std::fs::write(root.path().join("secret"), "not a public build asset").unwrap();
    symlink("../secret", root.path().join("dist/public.txt")).unwrap();
    assert!(capture(root.path()).is_err());
    std::fs::remove_file(root.path().join("dist/public.txt")).unwrap();
    symlink("..", root.path().join("dist/cycle")).unwrap();
    assert!(capture(root.path()).is_err());
    std::fs::remove_file(root.path().join("dist/cycle")).unwrap();
    std::fs::hard_link(
        root.path().join("secret"),
        root.path().join("dist/public.txt"),
    )
    .unwrap();
    assert!(capture(root.path()).is_err());
}

#[test]
fn removing_a_public_hard_link_after_open_does_not_hide_its_original_link_count() {
    let root = fixture();
    let outside = root.path().join("outside.txt");
    let public = root.path().join("dist/public.txt");
    std::fs::write(&outside, "private outside bytes").unwrap();
    std::fs::hard_link(&outside, &public).unwrap();
    let directory = File::open(root.path().join("dist")).unwrap();
    let observed = statat(&directory, "public.txt", AtFlags::SYMLINK_NOFOLLOW).unwrap();
    let opened = openat(
        &directory,
        "public.txt",
        OFlags::RDONLY | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .unwrap();
    std::fs::remove_file(public).unwrap();
    let current = rustix::fs::fstat(&opened).unwrap();
    assert_eq!(observed.st_nlink, 2);
    assert_eq!(current.st_nlink, 1);
    let error = validate_opened_asset(&observed, &current).unwrap_err();
    assert!(error.to_string().contains("Hard-linked"));
    let replacement = File::open(root.path().join("dist/game.js")).unwrap();
    assert!(validate_opened_asset(&observed, &rustix::fs::fstat(replacement).unwrap()).is_err());
}

#[test]
fn composed_entry_names_match_decomposed_directory_entries() {
    let root = fixture();
    std::fs::write(root.path().join("dist/cafe\u{301}.html"), "canonical entry").unwrap();
    let capture = from_path(
        root.path(),
        "dist",
        "caf\u{e9}.html",
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(capture.info.entry, "caf\u{e9}.html");
    assert_eq!(contents(&capture, "caf\u{e9}.html"), "canonical entry");
    assert!(!capture
        .source_watch()
        .changed(&AtomicBool::new(false))
        .unwrap());
}

#[test]
fn distinct_files_with_canonically_equivalent_names_are_refused() {
    let root = fixture();
    let composed = root.path().join("dist/caf\u{e9}.txt");
    let decomposed = root.path().join("dist/cafe\u{301}.txt");
    std::fs::write(&composed, "one").unwrap();
    std::fs::write(&decomposed, "two").unwrap();
    if rustix::fs::stat(&composed).unwrap().st_ino != rustix::fs::stat(&decomposed).unwrap().st_ino
    {
        assert!(capture(root.path())
            .err()
            .unwrap()
            .to_string()
            .contains("collide"));
    }
}

#[test]
fn real_fifo_is_refused_without_waiting_for_a_writer() {
    let root = fixture();
    assert!(cadre_process::command("/usr/bin/mkfifo")
        .arg(root.path().join("dist/pipe"))
        .status()
        .unwrap()
        .success());
    // A regression must fail promptly rather than hang the test process.
    let (sender, receiver) = std::sync::mpsc::channel();
    let path = root.path().to_owned();
    let worker = std::thread::spawn(move || {
        let _ = sender.send(capture(&path).is_err());
    });
    let result = receiver.recv_timeout(std::time::Duration::from_secs(2));
    if result.is_err() {
        // Unblock a broken blocking open so the fixture/thread still clean up.
        let _ = openat(
            CWD,
            root.path().join("dist/pipe"),
            OFlags::WRONLY | OFlags::NONBLOCK,
            Mode::empty(),
        );
    }
    assert!(result.unwrap());
    worker.join().unwrap();
}

#[test]
fn oversize_sparse_files_dependency_trees_and_deep_trees_are_refused() {
    let root = fixture();
    let big = File::create(root.path().join("dist/large.wasm")).unwrap();
    big.set_len(MAX_FILE + 1).unwrap();
    assert!(capture(root.path()).is_err());
    std::fs::remove_file(root.path().join("dist/large.wasm")).unwrap();
    std::fs::create_dir(root.path().join("dist/node_modules")).unwrap();
    assert!(capture(root.path()).is_err());
    std::fs::remove_dir(root.path().join("dist/node_modules")).unwrap();
    let mut path = root.path().join("dist");
    for _ in 0..MAX_DEPTH + 1 {
        path = path.join("a");
        std::fs::create_dir(&path).unwrap();
    }
    assert!(capture(root.path()).is_err());
}

#[test]
fn cancellation_precedes_source_inspection_and_drop_removes_private_bytes() {
    let cancelled = AtomicBool::new(true);
    let error = Capture::create(
        &File::open("/dev/null").unwrap(),
        ".",
        "index.html",
        &cancelled,
        &|_| Ok(()),
    )
    .err()
    .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    let root = fixture();
    assert!(Capture::create(
        &File::open(root.path().join("dist/game.js")).unwrap(),
        ".",
        "index.html",
        &AtomicBool::new(false),
        &|_| Ok(())
    )
    .is_err());
    let capture = capture(root.path()).unwrap();
    let path = capture._directory.path().to_owned();
    assert!(path.join("0").is_file());
    drop(capture);
    assert!(!path.exists());
}

#[test]
fn independent_asset_opens_do_not_share_file_offsets() {
    let root = fixture();
    let capture = capture(root.path()).unwrap();
    let mut one = capture.open(&capture.assets["game.js"]).unwrap();
    let mut two = capture.open(&capture.assets["game.js"]).unwrap();
    assert!(rustix::io::fcntl_getfd(&capture.root)
        .unwrap()
        .contains(rustix::io::FdFlags::CLOEXEC));
    assert!(rustix::io::fcntl_getfd(&one)
        .unwrap()
        .contains(rustix::io::FdFlags::CLOEXEC));
    let mut part = [0; 4];
    one.read_exact(&mut part).unwrap();
    assert_eq!(&part, b"old ");
    two.read_exact(&mut part).unwrap();
    assert_eq!(&part, b"old ");
}

#[test]
fn an_authorized_directory_handle_survives_root_rename_symlink_and_directory_replacement() {
    let parent = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let authorized = parent.path().join("authorized");
    let outside = parent.path().join("outside");
    std::fs::create_dir(&authorized).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(authorized.join("index.html"), "authorized bytes").unwrap();
    std::fs::write(outside.join("index.html"), "private outside content").unwrap();
    let pinned = File::open(&authorized).unwrap();
    std::fs::rename(&authorized, parent.path().join("original")).unwrap();
    symlink(&outside, &authorized).unwrap();
    let first = Capture::create(&pinned, ".", "index.html", &AtomicBool::new(false), &|_| {
        Ok(())
    })
    .unwrap();
    assert_eq!(contents(&first, "index.html"), "authorized bytes");
    std::fs::remove_file(&authorized).unwrap();
    std::fs::rename(&outside, &authorized).unwrap();
    let second = Capture::create(&pinned, ".", "index.html", &AtomicBool::new(false), &|_| {
        Ok(())
    })
    .unwrap();
    assert_eq!(contents(&second, "index.html"), "authorized bytes");
    assert_eq!(first.info.revision, second.info.revision);
}

#[test]
fn aggregate_bytes_are_bounded_even_when_each_file_is_small_enough() {
    let root = fixture();
    let baseline = capture(root.path()).unwrap().info.bytes;
    let payload = [0; 96];
    for name in ["a.pck", "b.pck", "c.pck"] {
        std::fs::write(root.path().join("dist").join(name), payload).unwrap();
    }
    let workspace = File::open(root.path()).unwrap();
    let capture_with_limit = |max_total_bytes| {
        Capture::capture_entries(
            &workspace,
            "dist",
            "index.html",
            &AtomicBool::new(false),
            false,
            max_total_bytes,
            &|_| Ok(()),
        )
    };
    let total = baseline + 3 * payload.len() as u64;
    assert_eq!(capture_with_limit(total).unwrap().info.bytes, total);
    let error = capture_with_limit(total - 1).err().unwrap();
    assert!(error.to_string().contains("byte limit"), "{error}");
}

#[test]
fn many_empty_assets_cannot_evade_the_file_count_limit() {
    let root = fixture();
    for index in 0..MAX_FILES {
        File::create(root.path().join("dist").join(format!("{index}.txt"))).unwrap();
    }
    let error = capture(root.path()).err().unwrap();
    assert!(
        error.to_string().contains("Too many preview assets"),
        "{error}"
    );
}

#[test]
fn source_checks_detect_same_size_rewrites_without_changing_served_revision() {
    let root = fixture();
    let capture = capture(root.path()).unwrap();
    let watch = capture.source_watch();
    let cancelled = AtomicBool::new(false);
    assert!(!watch.changed(&cancelled).unwrap());
    let path = root.path().join("dist/game.js");
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::write(&path, "new game").unwrap();
    // Size and mtime alone are insufficient; changing ctime still marks stale.
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(modified))
        .unwrap();
    assert!(watch.changed(&cancelled).unwrap());
    assert_eq!(contents(&capture, "game.js"), "old game");
}

#[test]
fn source_checks_detect_additions_deletion_and_replaced_built_directories() {
    for mutation in ["add", "delete", "replace", "symlink"] {
        let root = fixture();
        let capture = capture(root.path()).unwrap();
        let watch = capture.source_watch();
        match mutation {
            "add" => std::fs::write(root.path().join("dist/new.js"), "new").unwrap(),
            "delete" => std::fs::remove_file(root.path().join("dist/game.js")).unwrap(),
            _ => {
                std::fs::rename(root.path().join("dist"), root.path().join("previous")).unwrap();
                if mutation == "symlink" {
                    symlink("previous", root.path().join("dist")).unwrap();
                } else {
                    std::fs::create_dir(root.path().join("dist")).unwrap();
                    std::fs::write(root.path().join("dist/index.html"), "different root").unwrap();
                }
            }
        }
        assert!(
            watch.changed(&AtomicBool::new(false)).unwrap_or(true),
            "{mutation}"
        );
        assert_eq!(contents(&capture, "game.js"), "old game");
    }
}

#[test]
fn source_check_uses_pinned_workspace_and_checks_cancellation_before_io() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("workspace");
    std::fs::create_dir_all(root.join("dist")).unwrap();
    std::fs::write(root.join("dist/index.html"), "authorized game").unwrap();
    let watch = capture(&root).unwrap().source_watch();
    let moved = parent.path().join("moved");
    std::fs::rename(&root, &moved).unwrap();
    std::fs::create_dir_all(root.join("dist")).unwrap();
    std::fs::write(root.join("dist/index.html"), "different workspace").unwrap();
    assert!(!watch.changed(&AtomicBool::new(false)).unwrap());
    for (run, request) in [(true, false), (false, true)] {
        assert!(watch
            .changed_for_request(&AtomicBool::new(run), &AtomicBool::new(request))
            .is_err_and(|error| error.kind() == io::ErrorKind::Interrupted));
    }
    std::fs::remove_dir_all(moved.join("dist")).unwrap();
    assert!(watch
        .changed(&AtomicBool::new(true))
        .is_err_and(|error| error.kind() == io::ErrorKind::Interrupted));
    assert!(watch.changed(&AtomicBool::new(false)).is_err());
}

#[test]
fn touch_controls_transform_only_the_frozen_capture_and_identify_every_served_byte() {
    let root = fixture();
    std::fs::create_dir(root.path().join("dist/data")).unwrap();
    let original = "<!doctype html><html><body><canvas></canvas></body></html>";
    std::fs::write(root.path().join("dist/index.html"), original).unwrap();
    std::fs::write(
        root.path().join("dist/data/touch.json"),
        r#"{"stick":"arrows","buttons":[{"key":"Space","label":"Jump"}]}"#,
    )
    .unwrap();
    let a = capture(root.path()).unwrap();
    assert!(contents(&a, "index.html").contains("data-cadre-touch-controls"));
    assert!(contents(&a, "cadre-touch-controls.js").contains("const layout ="));
    assert_eq!(
        std::fs::read_to_string(root.path().join("dist/index.html")).unwrap(),
        original
    );
    assert!(!root.path().join("dist/cadre-touch-controls.js").exists());
    assert_eq!(a.info.files, a.assets.len());
    let mut bytes = 0;
    for (path, asset) in &a.assets {
        let data = contents(&a, path);
        bytes += data.len() as u64;
        assert_eq!(
            crate::node_runtime::sha256_hex(data.as_bytes()),
            asset.digest
        );
    }
    assert_eq!(a.info.bytes, bytes);
    std::fs::write(
        root.path().join("dist/data/touch.json"),
        r#"{"stick":"wasd"}"#,
    )
    .unwrap();
    let b = capture(root.path()).unwrap();
    assert_ne!(a.info.revision, b.info.revision);
    assert!(contents(&a, "cadre-touch-controls.js").contains("ArrowUp"));
}
#[test]
fn touch_nested_entry_invalid_schema_and_reserved_asset_collision_are_checked() {
    let root = fixture();
    std::fs::create_dir(root.path().join("dist/data")).unwrap();
    std::fs::create_dir(root.path().join("dist/game")).unwrap();
    std::fs::write(root.path().join("dist/game/play.html"), "<body></body>").unwrap();
    std::fs::write(
        root.path().join("dist/data/touch.json"),
        r#"{"stick":"wasd"}"#,
    )
    .unwrap();
    let a = from_path(
        root.path(),
        "dist",
        "game/play.html",
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(contents(&a, "game/play.html").contains("../cadre-touch-controls.js"));
    std::fs::write(root.path().join("dist/CADRE-TOUCH-CONTROLS.JS"), "source").unwrap();
    assert!(from_path(
        root.path(),
        "dist",
        "game/play.html",
        &AtomicBool::new(false)
    )
    .is_err());
    std::fs::remove_file(root.path().join("dist/CADRE-TOUCH-CONTROLS.JS")).unwrap();
    std::fs::write(
        root.path().join("dist/data/touch.json"),
        r#"{"stick":"arrows","script":"project.js"}"#,
    )
    .unwrap();
    assert!(from_path(
        root.path(),
        "dist",
        "game/play.html",
        &AtomicBool::new(false)
    )
    .is_err());
}
