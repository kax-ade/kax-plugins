//! Descriptor-relative files for the retained result and explicit project placement.
use super::{StudioError, StudioResult};
#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::path::Component;
use std::path::Path;

pub const MAX_IMAGE: u64 = 32 * 1024 * 1024;
pub fn io(error: impl std::fmt::Display) -> StudioError {
    StudioError::recoverable(
        "NATIVE_IMAGE_IO",
        format!("Image files could not be accessed safely: {error}"),
    )
}
#[cfg(unix)]
fn parts(path: &Path) -> StudioResult<Vec<&std::ffi::OsStr>> {
    let mut out = Vec::new();
    for component in path.components() {
        if let Component::Normal(name) = component {
            out.push(name);
        } else {
            return Err(io("Use a relative path without traversal."));
        }
    }
    if out.is_empty() {
        return Err(io("An image file is required."));
    }
    Ok(out)
}
#[cfg(unix)]
fn parent(
    root: &Path,
    relative: &Path,
    create: bool,
) -> StudioResult<(std::os::fd::OwnedFd, std::ffi::OsString)> {
    use rustix::fs::{mkdirat, open, openat, Mode, OFlags};
    let names = parts(relative)?;
    let mut fd = open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io)?;
    for name in &names[..names.len() - 1] {
        if create {
            match mkdirat(&fd, *name, Mode::from_raw_mode(0o700)) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(e) => return Err(io(e)),
            }
        }
        fd = openat(
            &fd,
            *name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io)?;
    }
    Ok((fd, names.last().unwrap().to_os_string()))
}
#[cfg(unix)]
pub fn read(root: &Path, relative: &Path, max: u64) -> StudioResult<Vec<u8>> {
    use rustix::fs::{openat, Mode, OFlags};
    let (fd, name) = parent(root, relative, false)?;
    let fd = openat(
        fd,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io)?;
    let file = std::fs::File::from(fd);
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() || meta.len() > max {
        return Err(io("Not a bounded regular file."));
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes).map_err(io)?;
    if bytes.len() as u64 > max {
        return Err(io("The image grew beyond its byte limit."));
    }
    Ok(bytes)
}
#[cfg(unix)]
pub fn write(root: &Path, relative: &Path, bytes: &[u8], replace: bool) -> StudioResult<()> {
    use rustix::fs::{openat, renameat, unlinkat, AtFlags, Mode, OFlags};
    let (fd, name) = parent(root, relative, true)?;
    let temporary = format!(".native-{}.tmp", uuid::Uuid::new_v4());
    let target = if replace {
        std::ffi::OsStr::new(&temporary)
    } else {
        &name
    };
    let file = openat(
        &fd,
        target,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
    .map_err(io)?;
    let result = (|| {
        let mut file = std::fs::File::from(file);
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(io)?;
        if replace {
            renameat(&fd, &temporary, &fd, &name).map_err(io)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = unlinkat(&fd, target, AtFlags::empty());
    }
    result
}
#[cfg(windows)]
pub fn read(root: &Path, relative: &Path, max: u64) -> StudioResult<Vec<u8>> {
    cadre_daemon_support::win_fs::read_bounded(root, relative, max).map_err(io)
}
#[cfg(windows)]
pub fn write(root: &Path, relative: &Path, bytes: &[u8], replace: bool) -> StudioResult<()> {
    cadre_daemon_support::win_fs::write_atomic(root, relative, bytes, replace).map_err(io)
}
#[cfg(not(any(unix, windows)))]
pub fn read(_: &Path, _: &Path, _: u64) -> StudioResult<Vec<u8>> {
    Err(unsupported())
}
#[cfg(not(any(unix, windows)))]
pub fn write(_: &Path, _: &Path, _: &[u8], _: bool) -> StudioResult<()> {
    Err(unsupported())
}
#[cfg(not(any(unix, windows)))]
fn unsupported() -> StudioError {
    StudioError::recoverable(
        "PLATFORM_UNSUPPORTED",
        "Native subscription images currently require macOS, Linux, or Windows.",
    )
}

pub fn png(bytes: &[u8]) -> StudioResult<(u32, u32)> {
    let invalid = || {
        StudioError::recoverable("NATIVE_IMAGE_INVALID", "Codex must return a complete static PNG, at most 4096 pixels per side and 16 million pixels.")
    };
    if bytes.len() as u64 > MAX_IMAGE {
        return Err(invalid());
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_limits(png::Limits {
        bytes: 96 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().map_err(|_| invalid())?;
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    if width == 0
        || height == 0
        || width > 4096
        || height > 4096
        || u64::from(width) * u64::from(height) > 16_000_000
        || info.animation_control.is_some()
    {
        return Err(invalid());
    }
    let mut output = vec![
        0;
        reader
            .output_buffer_size()
            .filter(|n| *n <= 96 * 1024 * 1024)
            .ok_or_else(invalid)?
    ];
    reader.next_frame(&mut output).map_err(|_| invalid())?;
    reader.finish().map_err(|_| invalid())?;
    Ok((width, height))
}

#[cfg(unix)]
pub fn read_range(
    root: &Path,
    relative: &Path,
    offset: u64,
    expected: u64,
    length: usize,
) -> StudioResult<Vec<u8>> {
    use rustix::fs::{openat, Mode, OFlags};
    use std::io::{Seek, SeekFrom};
    let (fd, name) = parent(root, relative, false)?;
    let fd = openat(
        fd,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io)?;
    let mut file = std::fs::File::from(fd);
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() || meta.len() != expected || expected > MAX_IMAGE || offset > expected {
        return Err(io(
            "The retained image size changed or the range is invalid.",
        ));
    }
    file.seek(SeekFrom::Start(offset)).map_err(io)?;
    let mut bytes = Vec::new();
    file.take(length as u64)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    Ok(bytes)
}
#[cfg(windows)]
pub fn read_range(
    root: &Path,
    relative: &Path,
    offset: u64,
    expected: u64,
    length: usize,
) -> StudioResult<Vec<u8>> {
    cadre_daemon_support::win_fs::read_range(root, relative, offset, expected, MAX_IMAGE, length)
        .map_err(io)
}
#[cfg(not(any(unix, windows)))]
pub fn read_range(_: &Path, _: &Path, _: u64, _: u64, _: usize) -> StudioResult<Vec<u8>> {
    Err(unsupported())
}
#[cfg(unix)]
pub fn remove(root: &Path, relative: &Path, directory: bool) -> StudioResult<()> {
    use rustix::fs::{unlinkat, AtFlags};
    let (fd, name) = match parent(root, relative, false) {
        Ok(value) => value,
        Err(error) => {
            if std::fs::symlink_metadata(root.join(relative))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                return Ok(());
            }
            return Err(error);
        }
    };
    match unlinkat(
        fd,
        name,
        if directory {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        },
    ) {
        Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(e) => Err(io(e)),
    }
}
#[cfg(windows)]
pub fn remove(root: &Path, relative: &Path, directory: bool) -> StudioResult<()> {
    cadre_daemon_support::win_fs::remove_checked(root, relative, directory).map_err(io)
}
#[cfg(not(any(unix, windows)))]
pub fn remove(_: &Path, _: &Path, _: bool) -> StudioResult<()> {
    Err(unsupported())
}
