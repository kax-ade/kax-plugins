//! A reviewed archive is the captured bytes, never a later read of the project.
use caseless::Caseless;
use rustix::fs::{openat, Dir, FileType, Mode, OFlags};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use unicode_normalization::UnicodeNormalization;

pub const MAX_TOTAL: u64 = 128 * 1024 * 1024;
const MAX_FILE: u64 = 64 * 1024 * 1024;
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub path: String,
    pub bytes: Option<u64>,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub id: String,
    pub directory: String,
    pub included: Vec<Entry>,
    pub excluded: Vec<Entry>,
    pub raw_bytes: u64,
    pub zip_bytes: u64,
    pub sha256: String,
    pub slim: bool,
    pub captured_bytes: u64,
    pub optimizations: Vec<Optimization>,
    pub warnings: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Optimization {
    pub path: String,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub reason: String,
}
pub struct Archive {
    pub review: Review,
    pub file: File,
}

pub fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
fn check(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::SeqCst) {
        Err(invalid("Export cancelled. Review the output again."))
    } else {
        Ok(())
    }
}
pub fn relative(path: &str) -> io::Result<Vec<&str>> {
    if path == "." {
        return Ok(Vec::new());
    }
    if path.is_empty()
        || path.len() > 512
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
    {
        return Err(invalid(
            "Choose a relative output directory inside this project.",
        ));
    }
    let parts: Vec<_> = path.split('/').collect();
    if parts.len() > 32 || parts.iter().any(|p| p.is_empty() || p.starts_with('.')) {
        return Err(invalid(
            "Hidden, absolute and traversing directories are not supported.",
        ));
    }
    Ok(parts)
}
fn portable(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase()
        .replace('¹', "1")
        .replace('²', "2")
        .replace('³', "3");
    !name.ends_with(['.', ' '])
        && !name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.chars().any(char::is_control)
        && !matches!(
            stem.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
}
fn exclusion(name: &str, directory: bool) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    if name.starts_with('.') {
        return Some("Hidden entry (not inspected)");
    }
    if directory
        && matches!(
            name.as_str(),
            "node_modules"
                | "target"
                | "src"
                | "source"
                | "references"
                | "reference"
                | "refs"
                | "docs"
                | "tests"
                | "test"
                | "__tests__"
        )
    {
        return Some("Source, reference or development directory (contents not inspected)");
    }
    let extension = name.rsplit('.').next().unwrap_or_default();
    if !directory
        && matches!(
            extension,
            "map"
                | "ts"
                | "tsx"
                | "jsx"
                | "rs"
                | "go"
                | "py"
                | "gd"
                | "cs"
                | "cpp"
                | "h"
                | "psd"
                | "blend"
                | "ase"
                | "aseprite"
                | "pem"
                | "key"
                | "p12"
                | "pfx"
                | "env"
        )
    {
        return Some("Source, reference or credential filename");
    }
    if !directory
        && matches!(
            name.as_str(),
            "package.json"
                | "package-lock.json"
                | "pnpm-lock.yaml"
                | "yarn.lock"
                | "cargo.lock"
                | "cargo.toml"
                | "project.godot"
        )
    {
        return Some("Development metadata");
    }
    None
}

impl Archive {
    pub fn create(workspace: &File, directory: &str, cancel: &AtomicBool) -> io::Result<Self> {
        check(cancel)?;
        let mut expected = kernel_path(workspace)?;
        let mut source = openat(workspace, ".", DIRECTORY, Mode::empty())?;
        for component in relative(directory)? {
            verify_path(&source, &expected)?;
            let next = openat(&source, component, DIRECTORY, Mode::empty())?;
            let actual = kernel_path(&next)?;
            // Use the actual spelling (case/Unicode normalization) while checking
            // that the newly opened directory remains a direct child of this pin.
            if actual.parent() != Some(expected.as_path()) {
                return Err(invalid(
                    "An output directory moved during capture. Review again.",
                ));
            }
            verify_path(&source, &expected)?;
            source = next;
            expected = actual;
        }
        verify_path(&source, &expected)?;
        let mut output = tempfile::tempfile()?;
        let mut zip = zip::ZipWriter::new(&mut output);
        let mut builder = Builder {
            source: expected,
            zip: &mut zip,
            included: Vec::new(),
            excluded: Vec::new(),
            names: BTreeSet::new(),
            raw: 0,
            entries: 0,
            report_bytes: 0,
            cancel,
        };
        builder.visit(&source, "", 0)?;
        if !builder.included.iter().any(|e| e.path == "index.html") {
            return Err(invalid("The selected output must contain index.html."));
        }
        builder.included.sort_by(|a, b| a.path.cmp(&b.path));
        builder.excluded.sort_by(|a, b| a.path.cmp(&b.path));
        let (included, excluded, raw_bytes) = (builder.included, builder.excluded, builder.raw);
        zip.finish()?;
        let zip_bytes = output.metadata()?.len();
        if zip_bytes > MAX_TOTAL + 8 * 1024 * 1024 {
            return Err(invalid("The ZIP exceeds 136 MiB."));
        }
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
        let sha256 = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Self {
            review: Review {
                id: uuid::Uuid::new_v4().to_string(),
                directory: directory.into(),
                included,
                excluded,
                raw_bytes,
                zip_bytes,
                sha256,
                slim: false,
                captured_bytes: raw_bytes,
                optimizations: Vec::new(),
                warnings: Vec::new(),
            },
            file: output,
        })
    }
}
struct Builder<'a, 'b> {
    source: PathBuf,
    zip: &'a mut zip::ZipWriter<&'b mut File>,
    included: Vec<Entry>,
    excluded: Vec<Entry>,
    names: BTreeSet<String>,
    raw: u64,
    entries: usize,
    report_bytes: usize,
    cancel: &'a AtomicBool,
}
impl Builder<'_, '_> {
    fn visit(&mut self, directory: &OwnedFd, prefix: &str, depth: usize) -> io::Result<()> {
        let expected = self.source.join(prefix.trim_end_matches('/'));
        verify_path(directory, &expected)?;
        if depth > 32 {
            return Err(invalid("The output exceeds 32 directory levels."));
        }
        let mut entries = Dir::read_from(directory)?;
        while let Some(entry) = entries.read() {
            check(self.cancel)?;
            let entry = entry?;
            let name = entry
                .file_name()
                .to_str()
                .map_err(|_| invalid("Output names must be UTF-8."))?;
            if matches!(name, "." | "..") {
                continue;
            }
            let path = format!("{prefix}{name}");
            self.entries += 1;
            self.report_bytes += path.len();
            if self.entries > 8192 || self.report_bytes > 1024 * 1024 || path.len() > 512 {
                return Err(invalid(
                    "The review exceeds 8192 entries, 1 MiB of path names or a 512-byte path.",
                ));
            }
            // Hidden entries are named, never opened or recursively inspected.
            if name.starts_with('.') {
                self.excluded.push(Entry {
                    path,
                    bytes: None,
                    reason: "Hidden entry (not inspected)".into(),
                });
                continue;
            }
            if !portable(name) {
                return Err(invalid("An output name is not portable to Windows."));
            }
            // Canonical Unicode folding merges case and normalization aliases.
            // Conservative extra matches refuse a review rather than overwrite
            // a member when the archive is extracted on another filesystem.
            let keys = collision_keys(&path);
            if !self.names.is_disjoint(&keys) {
                return Err(invalid("Case-insensitive output names collide."));
            }
            self.names.extend(keys);
            // NONBLOCK prevents a FIFO replacement from hanging before fstat.
            let fd = openat(
                directory,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::empty(),
            )?;
            verify_path(&fd, &self.source.join(&path))?;
            let stat = rustix::fs::fstat(&fd)?;
            let kind = FileType::from_raw_mode(stat.st_mode);
            if !matches!(kind, FileType::Directory | FileType::RegularFile) {
                return Err(invalid(
                    "Only ordinary files and directories can be exported.",
                ));
            }
            if let Some(reason) = exclusion(name, kind == FileType::Directory) {
                self.excluded.push(Entry {
                    path,
                    bytes: (kind == FileType::RegularFile).then_some(stat.st_size.max(0) as u64),
                    reason: reason.into(),
                });
                continue;
            }
            if kind == FileType::Directory {
                self.visit(&fd, &format!("{path}/"), depth + 1)?;
                continue;
            }
            if stat.st_nlink != 1 || stat.st_size < 0 || stat.st_size as u64 > MAX_FILE {
                return Err(invalid("Hard links and files over 64 MiB are unsupported."));
            }
            if self.included.len() >= 4096 {
                return Err(invalid("The output exceeds 4096 included files."));
            }
            self.zip.start_file(
                &path,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored)
                    .unix_permissions(0o644),
            )?;
            let mut input = File::from(fd);
            let mut bytes = 0;
            let mut buffer = vec![0; 64 * 1024];
            loop {
                check(self.cancel)?;
                let n = input.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                bytes += n as u64;
                self.raw += n as u64;
                if bytes > MAX_FILE || self.raw > MAX_TOTAL {
                    return Err(invalid("Export exceeds 64 MiB per file or 128 MiB total."));
                }
                self.zip.write_all(&buffer[..n])?;
            }
            verify_path(&input, &self.source.join(&path))?;
            self.included.push(Entry {
                path,
                bytes: Some(bytes),
                reason: "Included unchanged".into(),
            });
        }
        verify_path(directory, &expected)
    }
}

fn collision_key(path: &str) -> String {
    path.chars().nfd().default_case_fold().nfd().collect()
}
fn collision_keys(path: &str) -> BTreeSet<String> {
    // Windows also aliases dotless i with I through invariant uppercase,
    // whereas Unicode's default case fold intentionally keeps them distinct.
    [collision_key(path), collision_key(&path.to_uppercase())]
        .into_iter()
        .collect()
}

fn verify_path(fd: &impl std::os::fd::AsFd, expected: &Path) -> io::Result<()> {
    if kernel_path(fd)? != expected {
        return Err(invalid(
            "An output directory or file moved during capture. Review again.",
        ));
    }
    Ok(())
}
fn kernel_path(fd: &impl std::os::fd::AsFd) -> io::Result<PathBuf> {
    let current = rustix::fs::getpath(fd)?;
    Ok(PathBuf::from(
        current
            .to_str()
            .map_err(|_| invalid("Output names must be UTF-8."))?,
    ))
}

#[cfg(test)]
mod tests;
