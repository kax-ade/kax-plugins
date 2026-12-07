use super::*;
use std::fs;

fn capture(root: &std::path::Path) -> Archive {
    Archive::create(
        &crate::capture::open_directory(root).unwrap(),
        ".",
        &AtomicBool::new(false),
    )
    .unwrap()
}
fn files(archive: Archive) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut zip = zip::ZipArchive::new(archive.file).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut file = zip.by_index(i).unwrap();
            let name = file.name().unwrap().into_owned();
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).unwrap();
            (name, bytes)
        })
        .collect()
}
#[test]
fn phone_runtime_is_early_exact_reviewed_idempotent_and_source_is_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let html = "<!doctype html><html><head><meta charset=utf-8><script>window.first=1</script></head><body><canvas></canvas></body></html>";
    fs::write(root.path().join("index.html"), html).unwrap();
    let cancel = AtomicBool::new(false);
    let mut archive = apply(capture(root.path()), &cancel).unwrap();
    assert_eq!(
        fs::read_to_string(root.path().join("index.html")).unwrap(),
        html
    );
    assert!(archive
        .review
        .warnings
        .iter()
        .any(|w| w.contains("compatibility added")));
    let mut bytes = Vec::new();
    archive.file.seek(SeekFrom::Start(0)).unwrap();
    archive.file.read_to_end(&mut bytes).unwrap();
    assert_eq!(
        archive.review.sha256,
        cadre_plugin_studio_common::sha256_hex(&bytes)
    );
    assert_eq!(archive.review.zip_bytes, bytes.len() as u64);
    let first_sha = archive.review.sha256.clone();
    let first = files(archive);
    assert_eq!(first[SCRIPT], RUNTIME);
    assert_eq!(
        String::from_utf8(first["index.html"].clone()).unwrap(),
        html.replace("<head>", &format!("<head>{TAG}"))
    );
    for (name, bytes) in &first {
        fs::write(root.path().join(name), bytes).unwrap();
    }
    let again = apply(capture(root.path()), &cancel).unwrap();
    assert_eq!(
        first_sha, again.review.sha256,
        "re-export has identical ZIP bytes"
    );
    assert_eq!(first, files(again));
}
#[test]
fn unsafe_ambiguous_or_owned_pages_skip_with_visible_warning_and_exact_bytes() {
    let root = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    for html in [
        "<body>fragment</body>",
        "<!doctype html><html><script>early()</script><head></head><body></body></html>",
        "<html><head><meta http-equiv='Content-Security-Policy' content=\"script-src 'none'\"></head><body></body></html>",
        "<html><head><meta http-equiv='Content&#45;Security&#45;Policy' content=\"script-src 'none'\"></head><body></body></html>",
        "<html><head><base href='/other/'></head><body></body></html>",
        "<html><head></head><head></head><body></body></html>",
        "<html><head></head><body><template></template></body></html>",
        "<html><head></head><body><script><!--escaped</script></body></html>",
        "text<html><head></head><body></body></html>",
        "<!--><html><head></head><body></body></html>",
        "<html><head></head><body><script data-cadre-phone-runtime></script></body></html>",
    ] {
        fs::write(root.path().join("index.html"), html).unwrap();
        let before = files(capture(root.path()));
        let archive = apply(capture(root.path()), &cancel).unwrap();
        assert!(archive.review.warnings.iter().any(|w| w.contains("was not added")), "{html}");
        assert_eq!(before, files(archive), "{html}");
    }
    let html = "<html><head></head><body></body></html>";
    fs::write(root.path().join("index.html"), html).unwrap();
    for name in [SCRIPT, "CADRE-PHONE-RUNTIME.JS"] {
        fs::write(root.path().join(name), "project-owned").unwrap();
        let before = files(capture(root.path()));
        let archive = apply(capture(root.path()), &cancel).unwrap();
        assert!(archive
            .review
            .warnings
            .iter()
            .any(|w| w.contains("was not added")));
        assert_eq!(before, files(archive));
        fs::remove_file(root.path().join(name)).unwrap();
    }
}
#[test]
fn cancelled_phone_transform_refuses_to_publish() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("index.html"),
        "<html><head></head><body></body></html>",
    )
    .unwrap();
    assert!(apply(capture(root.path()), &AtomicBool::new(true)).is_err());
}

#[test]
fn phone_insertion_preserves_encoding_detection_boundary() {
    let root = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    for padding in [800, 930] {
        let html = format!("<!doctype html><html><head><!--{}--><meta charset=utf-8></head><body>清晨</body></html>", " ".repeat(padding));
        assert!(
            html.find("</head>").unwrap() < 1024,
            "original declaration fits"
        );
        fs::write(root.path().join("index.html"), &html).unwrap();
        let archive = apply(capture(root.path()), &cancel).unwrap();
        let skipped = archive
            .review
            .warnings
            .iter()
            .any(|w| w.contains("was not added"));
        let entries = files(archive);
        if padding == 930 {
            assert!(skipped);
            assert_eq!(entries["index.html"], html.as_bytes());
        } else {
            assert!(!skipped);
            assert!(entries.contains_key(SCRIPT));
            fs::write(root.path().join("index.html"), &entries["index.html"]).unwrap();
            fs::write(root.path().join(SCRIPT), RUNTIME).unwrap();
            assert_eq!(
                entries,
                files(apply(capture(root.path()), &cancel).unwrap())
            );
            fs::remove_file(root.path().join(SCRIPT)).unwrap();
        }
    }
}
