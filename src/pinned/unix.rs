//! Unix backend for [`super`]: `openat`/`fstatat`/`unlinkat` through `rustix`,
//! no `unsafe` (ADR-0024).

use std::ffi::OsStr;
use std::fs::File;
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, fstat, openat, statat, unlinkat};
use rustix::io::Errno;

use super::{RemoveError, Role, WalkError};

pub(crate) type Dir = OwnedFd;

/// Flags for a directory handle that is only ever used as the base of
/// relative calls. On Linux `O_PATH` needs no read permission, so a directory
/// with execute (search) permission only still works, as it does by path.
#[cfg(any(target_os = "linux", target_os = "android"))]
const DIR_FLAGS: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

/// The file itself: never through a link, never blocking on a FIFO swapped
/// in (issue #174), never acquiring a controlling terminal.
const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

pub(crate) fn open_root_dir(path: &Path) -> std::io::Result<Dir> {
    // The root itself is followed if it is a link: the user named it.
    Ok(openat(CWD, path, DIR_FLAGS, Mode::empty())?)
}

pub(crate) fn walk(root: &Dir, dirs: &[&OsStr], follow_symlinks: bool) -> Result<Dir, WalkError> {
    let flags = if follow_symlinks {
        DIR_FLAGS
    } else {
        DIR_FLAGS.union(OFlags::NOFOLLOW)
    };
    let mut current = rustix::io::fcntl_dupfd_cloexec(root, 0).map_err(io)?;
    for name in dirs {
        current = openat(&current, *name, flags, Mode::empty()).map_err(|e| match e {
            Errno::NOENT => WalkError::Missing,
            // A link opened with O_NOFOLLOW: ELOOP, or with O_PATH ENOTDIR;
            // a non-directory: ENOTDIR.
            Errno::LOOP | Errno::NOTDIR => WalkError::Displaced,
            e => io(e),
        })?;
    }
    Ok(current)
}

pub(crate) fn open_file(parent: &Dir, name: &OsStr, _role: Role) -> Result<File, WalkError> {
    let fd = openat(parent, name, FILE_FLAGS, Mode::empty()).map_err(|e| match e {
        Errno::NOENT => WalkError::Missing,
        Errno::LOOP => WalkError::FinalIsLink,
        e => io(e),
    })?;
    let stat = fstat(&fd).map_err(io)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(WalkError::NotRegular);
    }
    Ok(File::from(fd))
}

pub(crate) fn remove(parent: &Dir, name: &OsStr, file: File) -> Result<(), RemoveError> {
    // Unix cannot unlink an open file by its handle, so the name is resolved
    // once more — inside the held parent only — and must still be the file
    // that was verified (ADR-0024, "What remains").
    let verified = fstat(&file).map_err(remove_io)?;
    let now = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|e| match e {
        Errno::NOENT => RemoveError::Missing,
        e => remove_io(e),
    })?;
    if now.st_dev != verified.st_dev || now.st_ino != verified.st_ino {
        return Err(RemoveError::Replaced);
    }
    unlinkat(parent, name, AtFlags::empty()).map_err(|e| match e {
        Errno::NOENT => RemoveError::Missing,
        e => remove_io(e),
    })?;
    drop(file);
    Ok(())
}

fn io(e: Errno) -> WalkError {
    WalkError::Io(e.into())
}

fn remove_io(e: Errno) -> RemoveError {
    RemoveError::Io(e.into())
}
