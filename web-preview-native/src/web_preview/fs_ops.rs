//! Cross-platform pinned-directory and no-follow file primitives for `web_preview`.
//!
//! macOS uses `rustix` `openat(O_NOFOLLOW)` / `fstat` / `F_GETPATH`; Windows delegates to
//! `cadre_daemon_support::win_fs` (`FILE_FLAG_OPEN_REPARSE_POINT`, `GetFinalPathNameByHandleW`,
//! `GetFileInformationByHandle`, handle-bound `SetFileInformationByHandle`).
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

pub(super) type Stamp = [i128; 9];

#[cfg(unix)]
pub(super) type EntryRef<'a> = std::os::fd::BorrowedFd<'a>;
#[cfg(windows)]
pub(super) type EntryRef<'a> = &'a File;

#[derive(Clone, Copy, Debug)]
pub(crate) struct EntryMeta {
    pub is_dir: bool,
    pub is_regular: bool,
    pub links: u64,
    pub size: u64,
    pub stamp: Stamp,
}

#[cfg(unix)]
pub(super) fn entry_ref(file: &File) -> EntryRef<'_> {
    use std::os::fd::AsFd;
    file.as_fd()
}

#[cfg(windows)]
pub(super) fn entry_ref(file: &File) -> EntryRef<'_> {
    file
}

#[cfg(unix)]
mod imp {
    use super::*;
    use rustix::fs::{open, openat, statat, AtFlags, Dir, FileType, Mode, OFlags, Stat};

    const DIRECTORY: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    pub fn stamp_from_stat(stat: &Stat) -> Stamp {
        [
            i128::from(stat.st_dev),
            i128::from(stat.st_ino),
            i128::from(stat.st_mode),
            i128::from(stat.st_nlink),
            i128::from(stat.st_size),
            i128::from(stat.st_mtime),
            i128::from(stat.st_mtime_nsec),
            i128::from(stat.st_ctime),
            i128::from(stat.st_ctime_nsec),
        ]
    }

    pub fn open_dir_nofollow(path: &Path) -> io::Result<File> {
        Ok(open(path, DIRECTORY, Mode::empty())?.into())
    }

    pub fn clone_dir(dir: &File) -> io::Result<File> {
        Ok(openat(dir, ".", DIRECTORY, Mode::empty())?.into())
    }

    pub fn open_dir_at(parent: &File, name: &str) -> io::Result<File> {
        Ok(openat(parent, name, DIRECTORY, Mode::empty())?.into())
    }

    pub fn open_file_read_at(parent: &File, name: &str) -> io::Result<File> {
        Ok(openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )?
        .into())
    }

    pub fn create_file_excl_at(parent: &File, name: &str) -> io::Result<File> {
        Ok(openat(
            parent,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?
        .into())
    }

    pub fn open_entry_at(parent: &File, name: &str) -> io::Result<(File, EntryMeta)> {
        let observed = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let fd = openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )?;
        let stat = rustix::fs::fstat(&fd)?;
        if observed.st_dev != stat.st_dev
            || observed.st_ino != stat.st_ino
            || FileType::from_raw_mode(observed.st_mode) != FileType::from_raw_mode(stat.st_mode)
            || observed.st_nlink != stat.st_nlink
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Source entry changed while being opened",
            ));
        }
        let kind = FileType::from_raw_mode(stat.st_mode);
        let size = u64::try_from(stat.st_size).unwrap_or(u64::MAX);
        Ok((
            File::from(fd),
            EntryMeta {
                is_dir: kind == FileType::Directory,
                is_regular: kind == FileType::RegularFile,
                links: u64::from(stat.st_nlink),
                size,
                stamp: stamp_from_stat(&stat),
            },
        ))
    }

    pub fn for_each_dir_entry(
        dir: &File,
        mut visit: impl FnMut(String) -> io::Result<std::ops::ControlFlow<()>>,
    ) -> io::Result<()> {
        let mut entries = Dir::read_from(dir)?;
        while let Some(entry) = entries.read() {
            let entry = entry?;
            let name = entry.file_name().to_str().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "Asset names must be UTF-8")
            })?;
            if name == "." || name == ".." {
                continue;
            }
            if visit(name.to_owned())?.is_break() {
                break;
            }
        }
        Ok(())
    }

    pub fn kernel_path(file: &File) -> io::Result<PathBuf> {
        let raw = rustix::fs::getpath(file)?;
        let text = raw
            .to_str()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid kernel path"))?;
        Ok(PathBuf::from(text))
    }

    pub fn file_stamp(file: &File) -> io::Result<Stamp> {
        Ok(stamp_from_stat(&rustix::fs::fstat(file)?))
    }

    pub fn is_directory(file: &File) -> io::Result<bool> {
        Ok(FileType::from_raw_mode(rustix::fs::fstat(file)?.st_mode) == FileType::Directory)
    }

    pub fn unlink_at(parent: &File, name: &str) -> io::Result<()> {
        rustix::fs::unlinkat(parent, name, AtFlags::empty())?;
        Ok(())
    }

    pub fn rename_at(parent: &File, from: &str, to: &str) -> io::Result<()> {
        rustix::fs::renameat(parent, from, parent, to)?;
        Ok(())
    }

    pub fn sync_dir(dir: &File) -> io::Result<()> {
        rustix::fs::fsync(dir)?;
        Ok(())
    }

    pub fn replace_file_at(parent: &File, name: &str, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let mut output: File = openat(
            parent,
            name,
            OFlags::WRONLY | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?
        .into();
        output.write_all(bytes)
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use cadre_daemon_support::win_fs;

    fn split_ticks(ticks: i64) -> (i128, i128) {
        let secs = i128::from(ticks.div_euclid(10_000_000));
        let nanos = i128::from(ticks.rem_euclid(10_000_000)) * 100;
        (secs, nanos)
    }

    fn stamp_from_file(file: &File, id: win_fs::PhysicalIdentity) -> io::Result<Stamp> {
        let (last_write, change) = win_fs::file_basic_timestamps(file)?;
        let (m_sec, m_nsec) = split_ticks(last_write);
        let (c_sec, c_nsec) = split_ticks(change);
        let kind_bits: i128 = if id.is_dir {
            1
        } else if !id.is_reparse_point {
            2
        } else {
            0
        };
        Ok([
            i128::from(id.volume),
            i128::from(id.file_id),
            kind_bits,
            i128::from(id.links),
            i128::from(id.size),
            m_sec,
            m_nsec,
            c_sec,
            c_nsec,
        ])
    }

    pub fn open_dir_nofollow(path: &Path) -> io::Result<File> {
        win_fs::open_dir_handle(path)
    }

    pub fn clone_dir(dir: &File) -> io::Result<File> {
        dir.try_clone()
    }

    fn validate_entry_name(name: &str) -> io::Result<()> {
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':', '\0']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid single path component",
            ));
        }
        Ok(())
    }

    pub fn open_dir_at(parent: &File, name: &str) -> io::Result<File> {
        validate_entry_name(name)?;
        let parent_final = win_fs::final_path(parent)?;
        let child = win_fs::open_dir_handle(&parent_final.join(name))?;
        let child_final = win_fs::final_path(&child)?;
        if !child_final.starts_with(&parent_final) || child_final == parent_final {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "directory escaped its verified parent",
            ));
        }
        Ok(child)
    }

    pub fn open_file_read_at(parent: &File, name: &str) -> io::Result<File> {
        let parent_final = win_fs::final_path(parent)?;
        win_fs::open_private_file(&parent_final, name, false)
    }

    pub fn create_file_excl_at(parent: &File, name: &str) -> io::Result<File> {
        win_fs::create_file_excl(parent, name)
    }

    pub fn open_entry_at(parent: &File, name: &str) -> io::Result<(File, EntryMeta)> {
        validate_entry_name(name)?;
        let parent_final = win_fs::final_path(parent)?;
        let target = parent_final.join(name);
        let observed = win_fs::physical_identity(&target)?;
        let (file, id) = win_fs::open_entry_nofollow(&target)?;
        let child_final = win_fs::final_path(&file)?;
        if !child_final.starts_with(&parent_final)
            || child_final == parent_final
            || observed.volume != id.volume
            || observed.file_id != id.file_id
            || observed.is_dir != id.is_dir
            || observed.links != id.links
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Source entry changed while being opened",
            ));
        }
        let stamp = stamp_from_file(&file, id)?;
        Ok((
            file,
            EntryMeta {
                is_dir: id.is_dir,
                is_regular: !id.is_dir && !id.is_reparse_point,
                links: id.links,
                size: id.size,
                stamp,
            },
        ))
    }

    pub fn for_each_dir_entry(
        dir: &File,
        mut visit: impl FnMut(String) -> io::Result<std::ops::ControlFlow<()>>,
    ) -> io::Result<()> {
        let dir_final = win_fs::final_path(dir)?;
        for entry in std::fs::read_dir(&dir_final)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .to_str()
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "Asset names must be UTF-8")
                })?
                .to_owned();
            if visit(name)?.is_break() {
                break;
            }
        }
        Ok(())
    }

    pub fn kernel_path(file: &File) -> io::Result<PathBuf> {
        let raw = win_fs::final_path(file)?;
        Ok(PathBuf::from(cadre_fs::paths::strip_verbatim(
            &raw.to_string_lossy(),
        )))
    }

    pub fn file_stamp(file: &File) -> io::Result<Stamp> {
        let id = win_fs::handle_identity(file)?;
        stamp_from_file(file, id)
    }

    pub fn is_directory(file: &File) -> io::Result<bool> {
        let id = win_fs::handle_identity(file)?;
        Ok(id.is_dir && !id.is_reparse_point)
    }

    pub fn unlink_at(parent: &File, name: &str) -> io::Result<()> {
        let parent_final = win_fs::final_path(parent)?;
        win_fs::remove_checked(&parent_final, Path::new(name), false)
    }

    pub fn rename_at(parent: &File, from: &str, to: &str) -> io::Result<()> {
        validate_entry_name(from)?;
        validate_entry_name(to)?;
        let parent_final = win_fs::final_path(parent)?;
        let src = parent_final.join(from);
        let dst = parent_final.join(to);
        let src_id = win_fs::physical_identity(&src)?;
        if src_id.is_reparse_point {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to rename reparse point",
            ));
        }
        match win_fs::physical_identity(&dst) {
            Ok(dst_id) => {
                if dst_id.is_reparse_point || dst_id.is_dir {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "refusing to replace reparse point or directory",
                    ));
                }
                // Preserve destination DACL, attributes, creation time, and object ID.
                win_fs::replace_file_preserving_metadata(&dst, &src)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                win_fs::move_file(&src, &dst, true)
            }
            Err(err) => Err(err),
        }
    }

    pub fn sync_dir(_dir: &File) -> io::Result<()> {
        // Windows does not allow unprivileged FlushFileBuffers on directory handles;
        // atomic rename uses MOVEFILE_WRITE_THROUGH / SetFileInformationByHandle.
        Ok(())
    }

    pub fn replace_file_at(parent: &File, name: &str, bytes: &[u8]) -> io::Result<()> {
        let parent_final = win_fs::final_path(parent)?;
        win_fs::write_atomic(&parent_final, Path::new(name), bytes, true)
    }
}

pub(crate) use imp::*;
