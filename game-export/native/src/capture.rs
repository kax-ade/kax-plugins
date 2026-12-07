//! A reviewed archive is the captured bytes, never a later read of the project.
#[cfg(windows)]
use cadre_daemon_support::win_fs;
use caseless::Caseless;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use rustix::fs::{openat, Dir, FileType, Mode, OFlags};
use serde::Serialize;
use sha2::{Digest, Sha256};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::os::fd::OwnedFd;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use unicode_normalization::UnicodeNormalization;

pub const MAX_TOTAL: u64 = 128 * 1024 * 1024;
const MAX_FILE: u64 = 64 * 1024 * 1024;
#[cfg(any(target_os = "macos", target_os = "linux"))]
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[cfg(any(target_os = "macos", target_os = "linux"))]
type DirHandle = OwnedFd;
#[cfg(windows)]
type DirHandle = File;

/// Open a non-symlink/non-reparse directory as a pinned handle.
pub fn open_directory(path: &Path) -> io::Result<File> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        Ok(File::from(rustix::fs::open(
            path,
            DIRECTORY,
            Mode::empty(),
        )?))
    }
    #[cfg(windows)]
    {
        win_fs::open_dir_handle(path)
    }
}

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
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let mut source = openat(workspace, ".", DIRECTORY, Mode::empty())?;
        #[cfg(windows)]
        let mut source = workspace.try_clone()?;
        for component in relative(directory)? {
            verify_path(&source, &expected)?;
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let next = openat(&source, component, DIRECTORY, Mode::empty())?;
            #[cfg(windows)]
            let next = win_fs::open_dir_handle(&expected.join(component))?;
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
            #[cfg(windows)]
            source_handle: &source,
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
    #[cfg(windows)]
    source_handle: &'a DirHandle,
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
    fn visit(&mut self, directory: &DirHandle, prefix: &str, depth: usize) -> io::Result<()> {
        let expected = join_rel(&self.source, prefix);
        verify_path(directory, &expected)?;
        if depth > 32 {
            return Err(invalid("The output exceeds 32 directory levels."));
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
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
                self.visit_entry(directory, &expected, prefix, name, depth)?;
            }
        }
        #[cfg(windows)]
        {
            verify_path(self.source_handle, &self.source)?;
            for entry in std::fs::read_dir(&expected)? {
                check(self.cancel)?;
                verify_path(self.source_handle, &self.source)?;
                verify_path(directory, &expected)?;
                let entry = entry?;
                let file_name = entry.file_name();
                let name = file_name
                    .to_str()
                    .ok_or_else(|| invalid("Output names must be UTF-8."))?;
                if matches!(name, "." | "..") {
                    continue;
                }
                self.visit_entry(directory, &expected, prefix, name, depth)?;
            }
            verify_path(self.source_handle, &self.source)?;
        }
        verify_path(directory, &expected)
    }

    fn visit_entry(
        &mut self,
        directory: &DirHandle,
        expected_dir: &Path,
        prefix: &str,
        name: &str,
        depth: usize,
    ) -> io::Result<()> {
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
            return Ok(());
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
        let entry_expected = join_rel(&self.source, &path);

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let (handle, is_dir, size, nlink) = {
            let _ = expected_dir;
            // NONBLOCK prevents a FIFO replacement from hanging before fstat.
            let fd = openat(
                directory,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::empty(),
            )?;
            verify_path(&fd, &entry_expected)?;
            let stat = rustix::fs::fstat(&fd)?;
            let kind = FileType::from_raw_mode(stat.st_mode);
            if !matches!(kind, FileType::Directory | FileType::RegularFile) {
                return Err(invalid(
                    "Only ordinary files and directories can be exported.",
                ));
            }
            if kind == FileType::RegularFile && stat.st_size < 0 {
                return Err(invalid("Hard links and files over 64 MiB are unsupported."));
            }
            #[allow(clippy::useless_conversion)] // st_nlink is u16 on macOS and u64 on Linux x86_64
            let nlink = u64::from(stat.st_nlink);
            (
                fd,
                kind == FileType::Directory,
                stat.st_size.max(0) as u64,
                nlink,
            )
        };
        #[cfg(windows)]
        let (handle, is_dir, size, nlink) = {
            verify_path(self.source_handle, &self.source)?;
            verify_path(directory, expected_dir)?;
            let (file, id) = win_fs::open_entry_nofollow(&expected_dir.join(name))?;
            verify_path(&file, &entry_expected)?;
            verify_path(directory, expected_dir)?;
            verify_path(self.source_handle, &self.source)?;
            (file, id.is_dir, id.size, id.links)
        };

        if let Some(reason) = exclusion(name, is_dir) {
            self.excluded.push(Entry {
                path,
                bytes: (!is_dir).then_some(size),
                reason: reason.into(),
            });
            return Ok(());
        }
        if is_dir {
            return self.visit(&handle, &format!("{path}/"), depth + 1);
        }
        if nlink != 1 || size > MAX_FILE {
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
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let mut input = File::from(handle);
        #[cfg(windows)]
        let mut input = handle;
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
        verify_path(&input, &entry_expected)?;
        #[cfg(windows)]
        {
            verify_path(directory, expected_dir)?;
            verify_path(self.source_handle, &self.source)?;
        }
        self.included.push(Entry {
            path,
            bytes: Some(bytes),
            reason: "Included unchanged".into(),
        });
        Ok(())
    }
}

fn join_rel(base: &Path, rel: &str) -> PathBuf {
    let mut path = base.to_path_buf();
    for part in rel.split('/').filter(|part| !part.is_empty()) {
        path.push(part);
    }
    path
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

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn verify_path(fd: &impl std::os::fd::AsFd, expected: &Path) -> io::Result<()> {
    if kernel_path(fd)? != expected {
        return Err(invalid(
            "An output directory or file moved during capture. Review again.",
        ));
    }
    Ok(())
}
#[cfg(target_os = "macos")]
fn kernel_path(fd: &impl std::os::fd::AsFd) -> io::Result<PathBuf> {
    let current = rustix::fs::getpath(fd)?;
    Ok(PathBuf::from(
        current
            .to_str()
            .map_err(|_| invalid("Output names must be UTF-8."))?,
    ))
}
#[cfg(target_os = "linux")]
fn kernel_path(fd: &impl std::os::fd::AsFd) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd as _;
    let stat = rustix::fs::fstat(fd)?;
    if stat.st_nlink == 0 {
        return Err(invalid(
            "An output directory or file was removed during capture. Review again.",
        ));
    }
    let current =
        std::fs::read_link(format!("/proc/self/fd/{}", fd.as_fd().as_raw_fd())).map_err(|err| {
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            ) {
                invalid("Linux /proc/self/fd is unavailable; cannot verify output paths safely.")
            } else {
                err
            }
        })?;
    if current.to_str().is_none() {
        return Err(invalid("Output names must be UTF-8."));
    }
    Ok(current)
}

#[cfg(windows)]
fn verify_path(file: &File, expected: &Path) -> io::Result<()> {
    if kernel_path(file)? != expected {
        return Err(invalid(
            "An output directory or file moved during capture. Review again.",
        ));
    }
    Ok(())
}
#[cfg(windows)]
fn kernel_path(file: &File) -> io::Result<PathBuf> {
    let current = win_fs::final_path(file)?;
    if current.to_str().is_none() {
        return Err(invalid("Output names must be UTF-8."));
    }
    Ok(current)
}

#[cfg(test)]
mod tests;
