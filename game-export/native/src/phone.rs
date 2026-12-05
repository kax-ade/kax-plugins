//! Export-only phone compatibility. Never rewrite workspace files or relax CSP.
use super::capture::{invalid, Archive, Entry, MAX_TOTAL};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, Ordering};

pub const SCRIPT: &str = "cadre-phone-runtime.js";
pub const TAG: &str = "<script src=\"cadre-phone-runtime.js\" data-cadre-phone-runtime></script>";
pub const RUNTIME: &[u8] = include_bytes!("phone-runtime.js");

fn warning(mut archive: Archive, reason: &str) -> Archive {
    archive.review.warnings.push(format!(
        "Published phone compatibility was not added: {reason}. Captured page bytes are unchanged by this step."
    ));
    archive
}

pub fn apply(mut archive: Archive, cancel: &AtomicBool) -> io::Result<Archive> {
    if cancel.load(Ordering::SeqCst) {
        return Err(invalid("Export cancelled. Review again."));
    }
    let mut input = zip::ZipArchive::new(archive.file.try_clone()?)?;
    let mut entry = input.by_name("index.html")?;
    if entry.size() > crate::touch_controls::MAX_HTML {
        return Ok(warning(archive, "HTML exceeds 4 MiB"));
    }
    let mut html = Vec::new();
    entry.read_to_end(&mut html)?;
    drop(entry);
    let text = match std::str::from_utf8(&html) {
        Ok(s) if !html.contains(&0x1b) => s,
        _ => return Ok(warning(archive, "HTML is not supported UTF-8")),
    };
    let (at, already) = match crate::touch_controls::phone_insertion(text, TAG) {
        Ok(patch) => patch,
        Err(error) => {
            let reason = error.to_string();
            return Ok(warning(
                archive,
                reason.strip_prefix("Touch controls: ").unwrap_or(&reason),
            ));
        }
    };
    let conflict = archive.review.included.iter().any(|e| {
        e.path
            .split('/')
            .next()
            .is_some_and(|p| p.eq_ignore_ascii_case(SCRIPT))
            && e.path != SCRIPT
    });
    if conflict {
        return Ok(warning(
            archive,
            "phone runtime filename conflicts with an output entry",
        ));
    }
    let existing = archive.review.included.iter().any(|e| e.path == SCRIPT);
    if existing {
        let mut bytes = Vec::new();
        let mut file = input.by_name(SCRIPT)?;
        if file.size() > RUNTIME.len() as u64 {
            return Ok(warning(
                archive,
                "phone runtime filename is already owned by the game",
            ));
        }
        file.read_to_end(&mut bytes)?;
        if !already || bytes != RUNTIME {
            return Ok(warning(
                archive,
                "phone runtime filename or marker conflicts",
            ));
        }
    } else if already {
        return Ok(warning(
            archive,
            "phone runtime marker has no matching generated script",
        ));
    }
    if !existing && archive.review.included.len() >= 4096 {
        return Err(invalid("Phone runtime exceeds the 4096-file export limit."));
    }
    if !already {
        html.splice(at..at, TAG.bytes());
    }
    if !existing {
        archive.review.included.push(Entry {
            path: SCRIPT.into(),
            bytes: None,
            reason: "Generated published phone compatibility runtime".into(),
        });
    }
    archive.review.included.sort_by(|a, b| a.path.cmp(&b.path));
    let mut output = tempfile::tempfile()?;
    let mut zip = zip::ZipWriter::new(&mut output);
    let mut raw = 0;
    for entry in &mut archive.review.included {
        if cancel.load(Ordering::SeqCst) {
            return Err(invalid("Export cancelled. Review again."));
        }
        let mut bytes = Vec::new();
        match entry.path.as_str() {
            "index.html" => {
                bytes.extend_from_slice(&html);
                entry.reason = "HTML with early published phone compatibility".into();
            }
            SCRIPT => bytes.extend_from_slice(RUNTIME),
            _ => {
                input.by_name(&entry.path)?.read_to_end(&mut bytes)?;
            }
        }
        raw += bytes.len() as u64;
        if raw > MAX_TOTAL {
            return Err(invalid("Phone runtime exceeds the 128 MiB export limit."));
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
    archive.review.raw_bytes = raw;
    archive.review.zip_bytes = output.metadata()?.len();
    archive.review.included.sort_by(|a, b| a.path.cmp(&b.path));
    archive.review.warnings.push("Published phone compatibility added before game scripts: Safari tap promotion, low-specificity touch-action and measured fast coarse-pointer frame pacing. Source files are unchanged. Hosting CSP may block the runtime; test the extracted game. Physical-phone performance and persistence are not certified.".into());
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
    output.seek(SeekFrom::Start(0))?;
    archive.file = output;
    Ok(archive)
}

#[cfg(test)]
mod tests;
