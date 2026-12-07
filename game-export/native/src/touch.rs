//! Add only a validated host-owned runtime to the immutable reviewed archive.
use super::capture::{invalid, Archive, Entry, MAX_TOTAL};
use crate::touch_controls as touch;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Seek, SeekFrom, Write},
    sync::atomic::{AtomicBool, Ordering},
};

pub fn apply(mut archive: Archive, cancel: &AtomicBool) -> io::Result<Archive> {
    if !archive
        .review
        .included
        .iter()
        .any(|e| e.path == touch::LAYOUT)
    {
        return Ok(archive);
    }
    let mut input = zip::ZipArchive::new(archive.file)?;
    let mut read = |name: &str, limit: u64| -> io::Result<Option<Vec<u8>>> {
        if !archive.review.included.iter().any(|e| e.path == name) {
            return Ok(None);
        }
        let mut file = input.by_name(name)?;
        if file.size() > limit {
            return Err(invalid("Touch controls file exceeds its size limit."));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    };
    let layout = read(touch::LAYOUT, touch::MAX_LAYOUT)?.unwrap();
    let words = read(touch::WORDS, touch::MAX_WORDS)?;
    let html = read("index.html", touch::MAX_HTML)?.unwrap();
    let existing = read(touch::SCRIPT, 128 * 1024)?;
    let patch = touch::prepare(
        &layout,
        words.as_deref(),
        &html,
        "index.html",
        existing.as_deref(),
    )?;
    if archive.review.included.iter().any(|e| {
        e.path
            .split('/')
            .next()
            .is_some_and(|p| p.eq_ignore_ascii_case(touch::SCRIPT))
            && e.path != touch::SCRIPT
    }) {
        return Err(invalid(
            "Touch runtime filename conflicts with an existing output entry.",
        ));
    }
    if existing.is_none() && archive.review.included.len() >= 4096 {
        return Err(invalid("Touch runtime exceeds the 4096-file export limit."));
    }
    let mut output = tempfile::tempfile()?;
    let mut zip = zip::ZipWriter::new(&mut output);
    let mut raw = 0;
    if existing.is_none() {
        archive.review.included.push(Entry {
            path: touch::SCRIPT.into(),
            bytes: None,
            reason: "Generated declarative keyboard-to-touch runtime".into(),
        });
    }
    for entry in &mut archive.review.included {
        if cancel.load(Ordering::SeqCst) {
            return Err(invalid("Export cancelled. Review again."));
        }
        let mut bytes = Vec::new();
        match entry.path.as_str() {
            "index.html" => {
                bytes.extend_from_slice(&patch.html);
                entry.reason = "HTML with reviewed declarative touch controls".into();
            }
            touch::SCRIPT => bytes.extend_from_slice(&patch.script),
            _ => {
                input.by_name(&entry.path)?.read_to_end(&mut bytes)?;
            }
        }
        raw += bytes.len() as u64;
        if raw > MAX_TOTAL {
            return Err(invalid("Touch runtime exceeds the 128 MiB export limit."));
        }
        zip.start_file(
            &entry.path,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .unix_permissions(0o644),
        )?;
        zip.write_all(&bytes)?;
        entry.bytes = Some(bytes.len() as u64);
    }
    zip.finish()?;
    if output.metadata()?.len() > MAX_TOTAL + 8 * 1024 * 1024 {
        return Err(invalid("The ZIP exceeds 136 MiB."));
    }
    if cancel.load(Ordering::SeqCst) {
        return Err(invalid("Export cancelled. Review again."));
    }
    archive.review.raw_bytes = raw;
    archive.review.zip_bytes = output.metadata()?.len();
    archive.review.included.sort_by(|a, b| a.path.cmp(&b.path));
    archive.review.warnings.push("Declarative touch controls added to the captured HTML. Source files are unchanged. Test the extracted game; synthetic keys may not be accepted by every engine. iOS compatibility, physical-phone performance and save durability are not certified.".into());
    output.seek(SeekFrom::Start(0))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(invalid("Export cancelled. Review again."));
        }
        let n = output.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    archive.review.sha256 = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    archive.file = output;
    Ok(archive)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn touch_export_hashes_exact_transformed_bytes_and_preserves_source_and_reexports() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("data")).unwrap();
        let html = "<!doctype html><html><body><canvas></canvas></body></html>";
        fs::write(root.path().join("index.html"), html).unwrap();
        fs::write(
            root.path().join(touch::LAYOUT),
            r#"{"stick":"wasd","buttons":[{"key":"Space","label":"Jump"}]}"#,
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let archive = apply(
            Archive::create(
                &crate::capture::open_directory(root.path()).unwrap(),
                ".",
                &cancel,
            )
            .unwrap(),
            &cancel,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(root.path().join("index.html")).unwrap(),
            html
        );
        let expected = archive.review.sha256.clone();
        let expected_bytes = archive.review.raw_bytes;
        let mut bytes = Vec::new();
        let mut file = archive.file;
        file.seek(SeekFrom::Start(0)).unwrap();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(expected, cadre_plugin_studio_common::sha256_hex(&bytes));
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(zip.len(), 3);
        let mut actual = String::new();
        zip.by_name("index.html")
            .unwrap()
            .read_to_string(&mut actual)
            .unwrap();
        assert!(actual.contains("data-cadre-touch-controls"));
        let mut total = 0;
        for i in 0..zip.len() {
            let mut f = zip.by_index(i).unwrap();
            let p = root.path().join(f.name().unwrap().as_ref());
            let mut data = Vec::new();
            f.read_to_end(&mut data).unwrap();
            total += data.len() as u64;
            fs::write(p, data).unwrap();
        }
        assert_eq!(total, expected_bytes);
        let again = apply(
            Archive::create(
                &crate::capture::open_directory(root.path()).unwrap(),
                ".",
                &cancel,
            )
            .unwrap(),
            &cancel,
        )
        .unwrap();
        assert_eq!(again.review.raw_bytes, expected_bytes);
        assert_eq!(again.review.included.len(), 3);
    }
    #[test]
    fn invalid_layout_and_runtime_alias_fail_closed() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("data")).unwrap();
        fs::write(root.path().join("index.html"), "<body></body>").unwrap();
        let cancel = AtomicBool::new(false);
        for layout in [r#"{"buttons":[{"key":"MetaLeft"}]}"#, r#"{"stick":"wasd"}"#] {
            fs::write(root.path().join(touch::LAYOUT), layout).unwrap();
            fs::write(root.path().join("CADRE-TOUCH-CONTROLS.JS"), "project").unwrap();
            assert!(apply(
                Archive::create(
                    &crate::capture::open_directory(root.path()).unwrap(),
                    ".",
                    &cancel
                )
                .unwrap(),
                &cancel
            )
            .is_err());
        }
    }
    #[test]
    fn reviewed_zip_includes_transformed_html_script_and_layout() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("data")).unwrap();
        fs::write(
            root.path().join("index.html"),
            include_str!("touch_controls/fixture.html"),
        )
        .unwrap();
        fs::write(root.path().join(touch::LAYOUT),r#"{"stick":"wasd","buttons":[{"id":"jump","key":"Space","label":{"en":"Jump","zh":"跳跃","ja":"ジャンプ"}},{"id":"also","key":"Space","label":{"en":"Also","zh":"也跳跃","ja":"もう一つ"}}]}"#).unwrap();
        let cancel = AtomicBool::new(false);
        let captured = Archive::create(
            &crate::capture::open_directory(root.path()).unwrap(),
            ".",
            &cancel,
        )
        .unwrap();
        let archive = apply(captured, &cancel).unwrap();
        let mut zip = zip::ZipArchive::new(archive.file).unwrap();
        for name in ["index.html", touch::SCRIPT, touch::LAYOUT] {
            let mut exported = Vec::new();
            zip.by_name(name)
                .unwrap()
                .read_to_end(&mut exported)
                .unwrap();
            assert!(!exported.is_empty(), "ZIP must include non-empty {name}");
        }
    }
}
