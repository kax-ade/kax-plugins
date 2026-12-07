//! Copy-only optimization of an already captured archive.
use super::{
    capture::{invalid, Archive, Optimization},
    glb,
    reachability::{self, Names},
};
use crate::font_subset as fonts;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Seek, SeekFrom, Write},
    sync::atomic::{AtomicBool, Ordering},
};

fn check(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::SeqCst) {
        Err(invalid("Export cancelled. Review again."))
    } else {
        Ok(())
    }
}
pub fn apply(mut archive: Archive, cancel: &AtomicBool) -> io::Result<Archive> {
    check(cancel)?;
    let mut input = zip::ZipArchive::new(archive.file)?;
    let mut names = Names::default();
    let mut text_bytes = 0;
    for entry in &archive.review.included {
        check(cancel)?;
        if matches!(
            reachability::extension(&entry.path).as_str(),
            "pck" | "pak" | "wasm" | "scn" | "translation" | "mo" | "fbx" | "blend"
        ) {
            names.keep_all = true;
            names.outside_text = true;
        }
        if reachability::extension(&entry.path) == "glb" {
            let mut bytes = Vec::new();
            input.by_name(&entry.path)?.read_to_end(&mut bytes)?;
            match glb::dependency_text(&bytes) {
                Ok(text) => {
                    text_bytes += text.len() as u64;
                    if text_bytes <= 16 * 1024 * 1024 {
                        names.note(text);
                    } else {
                        names.keep_all = true;
                        names.outside_text = true;
                    }
                }
                Err(_) => {
                    names.keep_all = true;
                    names.outside_text = true;
                }
            }
            continue;
        }
        if !reachability::text(&entry.path) || reachability::catalogue(&entry.path) {
            continue;
        }
        let mut file = input.by_name(&entry.path)?;
        text_bytes += file.size();
        if file.size() > 4 * 1024 * 1024 || text_bytes > 16 * 1024 * 1024 {
            names.keep_all = true;
            names.outside_text = true;
            continue;
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        match std::str::from_utf8(&bytes) {
            Ok(text) => names.note(text),
            Err(_) => {
                names.keep_all = true;
                names.outside_text = true;
            }
        }
    }
    archive.review.slim = true;
    archive.review.warnings.push("Slimming reads bounded local text, not runtime behavior. Inspect every held-back path and test the extracted game. Filename exclusions still apply; excluded directories are not inspected.".into());
    if names.keep_all {
        archive.review.warnings.push("All media retained: folder enumeration, uncertain or remote code, opaque runtime content, invalid or oversized text prevents a bounded reachability decision.".into());
    }
    if names.outside_text {
        archive.review.warnings.push("Fonts retained whole: dynamic, external or opaque text cannot be bounded to local characters.".into());
    }
    let kept = fonts::characters(&names.characters);
    let mut output = tempfile::tempfile()?;
    let mut zip = zip::ZipWriter::new(&mut output);
    let mut remaining_pixels = 64 * 1024 * 1024;
    let mut included = Vec::new();
    let mut raw = 0;
    for mut entry in archive.review.included {
        check(cancel)?;
        if reachability::media(&entry.path) && !names.named(&entry.path) {
            entry.reason = "No media name found in bounded captured text".into();
            archive.review.excluded.push(entry);
            continue;
        }
        let mut bytes = Vec::new();
        input.by_name(&entry.path)?.read_to_end(&mut bytes)?;
        let before = bytes.len() as u64;
        let extension = reachability::extension(&entry.path);
        let result = if extension == "glb" {
            Some((
                glb::shrink(&bytes, cancel, &mut remaining_pixels),
                "Embedded JPEG/PNG pictures reduced to at most 2048 pixels",
            ))
        } else if matches!(extension.as_str(), "ttf" | "otf")
            && before >= 512 * 1024
            && !names.outside_text
        {
            Some((
                fonts::subset(&bytes, &kept),
                "Font subset to reviewed local characters and baseline ranges",
            ))
        } else {
            None
        };
        if let Some((result, reason)) = result {
            match result {
                Ok(Some(smaller)) => {
                    entry.reason = reason.into();
                    archive.review.optimizations.push(Optimization {
                        path: entry.path.clone(),
                        before_bytes: before,
                        after_bytes: smaller.len() as u64,
                        reason: reason.into(),
                    });
                    bytes = smaller;
                }
                Ok(None) => {
                    entry.reason =
                        "Included unchanged: optimization did not produce smaller bytes".into()
                }
                Err(reason) => entry.reason = format!("Included unchanged: {reason}"),
            }
        }
        check(cancel)?;
        zip.start_file(
            &entry.path,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .unix_permissions(0o644),
        )?;
        zip.write_all(&bytes)?;
        raw += bytes.len() as u64;
        entry.bytes = Some(bytes.len() as u64);
        included.push(entry);
    }
    zip.finish()?;
    check(cancel)?;
    archive.review.included = included;
    archive.review.excluded.sort_by(|a, b| a.path.cmp(&b.path));
    archive.review.raw_bytes = raw;
    archive.review.zip_bytes = output.metadata()?.len();
    output.seek(SeekFrom::Start(0))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        check(cancel)?;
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
    use std::io::Read;

    #[test]
    fn slim_removes_only_unnamed_media_from_the_immutable_capture() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("assets")).unwrap();
        std::fs::write(
            root.path().join("index.html"),
            "<img src='assets/kept.png'>",
        )
        .unwrap();
        for name in ["kept.png", "unused.png"] {
            std::fs::write(root.path().join("assets").join(name), name).unwrap();
        }
        let cancel = AtomicBool::new(false);
        let captured = Archive::create(
            &crate::capture::open_directory(root.path()).unwrap(),
            ".",
            &cancel,
        )
        .unwrap();
        std::fs::write(root.path().join("index.html"), "changed").unwrap();
        let archive = apply(captured, &cancel).unwrap();
        let mut zip = zip::ZipArchive::new(archive.file).unwrap();
        assert!(
            zip.by_name("assets/unused.png").is_err(),
            "unused media must be removed"
        );
        let mut text = String::new();
        zip.by_name("index.html")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "<img src='assets/kept.png'>");
        assert!(zip.by_name("assets/kept.png").is_ok());
        assert_eq!(
            std::fs::read(root.path().join("assets/unused.png")).unwrap(),
            b"unused.png"
        );
        assert!(archive
            .review
            .excluded
            .iter()
            .any(|e| e.path == "assets/unused.png"));
    }
    #[test]
    fn retained_models_keep_external_dependencies() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("index.html"), "model.glb model.obj").unwrap();
        let mut json = br#"{"asset":{"version":"2.0"},"images":[{"uri":"albedo.png"}]}"#.to_vec();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let mut glb = Vec::new();
        for n in [
            0x46546c67u32,
            2,
            (20 + json.len()) as u32,
            json.len() as u32,
            0x4e4f534a,
        ] {
            glb.extend(n.to_le_bytes());
        }
        glb.extend(json);
        std::fs::write(root.path().join("model.glb"), glb).unwrap();
        std::fs::write(root.path().join("model.obj"), "mtllib model.mtl").unwrap();
        std::fs::write(root.path().join("model.mtl"), "map_Kd stone wall.png").unwrap();
        for name in ["albedo.png", "stone wall.png", "unused.png"] {
            std::fs::write(root.path().join(name), name).unwrap();
        }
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
        let mut zip = zip::ZipArchive::new(archive.file).unwrap();
        assert!(zip.by_name("albedo.png").is_ok());
        assert!(zip.by_name("stone wall.png").is_ok());
        assert!(zip.by_name("unused.png").is_err());
    }
    #[test]
    fn real_font_copy_is_subset_but_outside_text_and_opaque_packs_preserve_it() {
        for mode in ["local", "outside", "opaque"] {
            let root = tempfile::tempdir().unwrap();
            let html = if mode == "outside" {
                "<input><style>@font-face {src:url(font.ttf)}</style>ABC"
            } else {
                "<style>@font-face {src:url(font.ttf)}</style>ABC"
            };
            std::fs::write(root.path().join("index.html"), html).unwrap();
            let mut font = include_bytes!("fixtures/Abel-Regular.ttf").to_vec();
            font.resize(512 * 1024, 0);
            std::fs::write(root.path().join("font.ttf"), &font).unwrap();
            std::fs::write(root.path().join("unused.png"), "unused").unwrap();
            if mode == "opaque" {
                std::fs::write(root.path().join("game.pck"), "opaque").unwrap();
            }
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
            let mut zip = zip::ZipArchive::new(archive.file).unwrap();
            let mut actual = Vec::new();
            zip.by_name("font.ttf")
                .unwrap()
                .read_to_end(&mut actual)
                .unwrap();
            if mode == "local" {
                assert!(
                    actual.len() < font.len(),
                    "font unchanged: {:?}, {:?}",
                    archive.review.included,
                    archive.review.warnings
                );
                assert_eq!(archive.review.optimizations.len(), 1);
                assert_eq!(
                    archive.review.optimizations[0].after_bytes,
                    actual.len() as u64
                );
                assert!(archive.review.captured_bytes > archive.review.raw_bytes);
            } else {
                assert_eq!(actual, font);
                assert!(archive.review.optimizations.is_empty());
                assert!(archive
                    .review
                    .warnings
                    .iter()
                    .any(|w| w.contains("Fonts retained whole")));
            }
            assert_eq!(std::fs::read(root.path().join("font.ttf")).unwrap(), font);
            assert_eq!(zip.by_name("unused.png").is_ok(), mode == "opaque");
        }
    }
    #[test]
    fn oversized_text_retains_media_and_cancelled_transform_refuses_output() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("index.html"), "game").unwrap();
        std::fs::write(root.path().join("unused.png"), "unused").unwrap();
        std::fs::write(
            root.path().join("large.js"),
            vec![b'x'; 4 * 1024 * 1024 + 1],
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
        assert!(archive
            .review
            .included
            .iter()
            .any(|e| e.path == "unused.png"));
        let captured = Archive::create(
            &crate::capture::open_directory(root.path()).unwrap(),
            ".",
            &cancel,
        )
        .unwrap();
        assert!(apply(captured, &AtomicBool::new(true)).is_err());
    }
}
