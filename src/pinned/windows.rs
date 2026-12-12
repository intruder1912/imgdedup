//! Windows backend for [`super`]: relative `NtCreateFile` and delete by handle
//! (ADR-0024). The only module in imgdedup allowed `unsafe`: three FFI calls
//! (`NtCreateFile`, `SetFileInformationByHandle`, `RtlNtStatusToDosError`)
//! plus taking ownership of the returned handle, each with its SAFETY
//! reasoning, modelled on std's own CVE-2022-21658 `remove_dir_all` code.
#![allow(unsafe_code)]

use std::ffi::{OsStr, c_void};
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr;

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
    FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, HANDLE, NTSTATUS,
    OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, RtlNtStatusToDosError, STATUS_DELETE_PENDING,
    STATUS_FILE_IS_A_DIRECTORY, STATUS_INVALID_PARAMETER, STATUS_NOT_A_DIRECTORY,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND, STATUS_REPARSE_POINT_ENCOUNTERED,
    STATUS_SHARING_VIOLATION, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ACCESS_RIGHTS, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_INFO_BY_HANDLE_CLASS, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
    FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
    FileDispositionInfo, FileDispositionInfoEx, SYNCHRONIZE, SetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use super::{RemoveError, Role, WalkError};

pub(crate) type Dir = File;

const DIR_ACCESS: FILE_ACCESS_RIGHTS =
    FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
/// Directory handles never stop the user (or Explorer, a sync client)
/// renaming or deleting the tree during a long run.
const SHARE_ALL: FILE_SHARE_MODE = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

pub(crate) fn open_root_dir(path: &Path) -> io::Result<Dir> {
    // Followed if the root itself is a link: the user named it.
    OpenOptions::new()
        .access_mode(DIR_ACCESS)
        .share_mode(SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

pub(crate) fn walk(root: &Dir, dirs: &[&OsStr], follow_symlinks: bool) -> Result<Dir, WalkError> {
    let mut current = root.try_clone().map_err(WalkError::Io)?;
    let reparse = if follow_symlinks {
        0
    } else {
        FILE_OPEN_REPARSE_POINT
    };
    for name in dirs {
        let next = nt_open(
            &current,
            name,
            DIR_ACCESS,
            SHARE_ALL,
            FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | reparse,
        )
        .map_err(|status| walk_error(status, WalkError::Displaced))?;
        // Only name-surrogate reparse points (junctions, symbolic links) are
        // links. OneDrive placeholders and deduplicated files are reparse
        // points too, and are accepted, as everywhere else (ADR-0024, step 2).
        if !follow_symlinks && is_link(&next)? {
            return Err(WalkError::Displaced);
        }
        current = next;
    }
    Ok(current)
}

pub(crate) fn open_file(parent: &Dir, name: &OsStr, role: Role) -> Result<File, WalkError> {
    // The candidate is shared for reading only, so nobody can write, rename
    // or delete it between the comparison and its removal. The keeper shares
    // delete as well (so a hard link to it can still be opened as the
    // candidate and reported as the same file), but never write: its content
    // cannot change while it is held.
    let (access, share) = match role {
        Role::Candidate => (
            DELETE | FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ,
        ),
        Role::Keeper => (
            FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
        ),
    };
    let options = FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT;
    let file = nt_open(
        parent,
        name,
        access,
        share,
        options | FILE_OPEN_REPARSE_POINT,
    )
    .map_err(|status| walk_error(status, WalkError::NotRegular))?;
    let meta = file.metadata().map_err(WalkError::Io)?;
    if meta.file_type().is_symlink() {
        return Err(WalkError::FinalIsLink);
    }
    if !meta.is_file() {
        return Err(WalkError::NotRegular);
    }
    // A non-surrogate reparse point (a OneDrive placeholder, a WOF-compressed
    // or deduplicated file) is opened again without FILE_OPEN_REPARSE_POINT,
    // so reads reach its data. The first handle is closed before that: its
    // read-only sharing would refuse the second open's DELETE access. The
    // file's identity (volume serial number and file index) is taken first and
    // must match the reopened file, so a swap between the two opens is caught.
    if is_reparse_point(&meta) {
        let first = identity(&file)?;
        drop(file);
        let data = nt_open(parent, name, access, share, options)
            .map_err(|status| walk_error(status, WalkError::NotRegular))?;
        if identity(&data)? != first {
            return Err(WalkError::Displaced);
        }
        return Ok(data);
    }
    Ok(file)
}

pub(crate) fn remove(_parent: &Dir, _name: &OsStr, file: File) -> Result<(), RemoveError> {
    // Delete by handle: exactly the file that was verified. POSIX semantics
    // remove the name at once; read-only files are deleted, as
    // `std::fs::remove_file` does (owner decision, ADR-0024).
    let ex = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    match set_info(&file, FileDispositionInfoEx, &ex) {
        Ok(()) => {}
        Err(e)
            if [
                ERROR_INVALID_PARAMETER,
                ERROR_NOT_SUPPORTED,
                ERROR_INVALID_FUNCTION,
            ]
            .iter()
            .any(|code| e.raw_os_error() == Some(*code as i32)) =>
        {
            // Older Windows or a filesystem without the extended call (FAT):
            // the classic disposition, which refuses read-only files.
            set_info(
                &file,
                FileDispositionInfo,
                &FILE_DISPOSITION_INFO { DeleteFile: true },
            )
            .map_err(RemoveError::Io)?;
        }
        Err(e) => return Err(RemoveError::Io(e)),
    }
    drop(file);
    Ok(())
}

fn identity(file: &File) -> Result<(u64, u64), WalkError> {
    let info = winapi_util::file::information(file).map_err(WalkError::Io)?;
    Ok((info.volume_serial_number(), info.file_index()))
}

/// Windows has no per-process open-file limit that handles here could reach.
pub(crate) fn raise_open_file_limit() -> Option<u64> {
    None
}

pub(crate) fn open_file_limit() -> Option<u64> {
    None
}

fn is_link(file: &File) -> Result<bool, WalkError> {
    Ok(file
        .metadata()
        .map_err(WalkError::Io)?
        .file_type()
        .is_symlink())
}

fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Map an NTSTATUS from [`nt_open`]; `wrong_kind` is what a "not a
/// directory" / "is a directory" answer means for this open.
fn walk_error(status: NTSTATUS, wrong_kind: WalkError) -> WalkError {
    match status {
        STATUS_OBJECT_NAME_NOT_FOUND | STATUS_OBJECT_PATH_NOT_FOUND | STATUS_DELETE_PENDING => {
            WalkError::Missing
        }
        STATUS_NOT_A_DIRECTORY | STATUS_FILE_IS_A_DIRECTORY => wrong_kind,
        STATUS_REPARSE_POINT_ENCOUNTERED => WalkError::Displaced,
        STATUS_SHARING_VIOLATION => WalkError::InUse(status_error(status)),
        _ => WalkError::Io(status_error(status)),
    }
}

fn status_error(status: NTSTATUS) -> io::Error {
    // SAFETY: a pure conversion function with no pointers or side effects.
    let code = unsafe { RtlNtStatusToDosError(status) };
    io::Error::from_raw_os_error(code as i32)
}

/// Open `name` relative to the directory handle `parent`, not following a
/// reparse point in the name itself (`OBJ_DONT_REPARSE`, retried without it
/// where the system does not support it, as std does).
fn nt_open(
    parent: &File,
    name: &OsStr,
    access: FILE_ACCESS_RIGHTS,
    share: FILE_SHARE_MODE,
    options: u32,
) -> Result<File, NTSTATUS> {
    let wide: Vec<u16> = name.encode_wide().collect();
    // A plain component: no separators, no alternate data stream.
    if wide.is_empty()
        || wide
            .iter()
            .any(|&c| c == b'\\' as u16 || c == b'/' as u16 || c == b':' as u16)
    {
        return Err(STATUS_REPARSE_POINT_ENCOUNTERED);
    }
    let bytes = wide.len() * 2;
    let Ok(length) = u16::try_from(bytes) else {
        return Err(STATUS_INVALID_PARAMETER);
    };
    let unicode = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: wide.as_ptr().cast_mut(),
    };
    let mut attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle() as HANDLE,
        ObjectName: &unicode,
        // OBJ_DONT_REPARSE only together with FILE_OPEN_REPARSE_POINT, as
        // std does: on an open that is meant to follow a link (the walk under
        // --follow-symlinks, the reparse reopen above) it would turn every
        // reparse into a failure.
        Attributes: if options & FILE_OPEN_REPARSE_POINT != 0 {
            OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE
        } else {
            OBJ_CASE_INSENSITIVE
        },
        SecurityDescriptor: ptr::null(),
        SecurityQualityOfService: ptr::null(),
    };
    let mut status = call_nt_create(&attributes, access, share, options);
    if matches!(status, Err(STATUS_INVALID_PARAMETER))
        && attributes.Attributes & OBJ_DONT_REPARSE != 0
    {
        // OBJ_DONT_REPARSE is not supported before Windows 10 1709.
        attributes.Attributes = OBJ_CASE_INSENSITIVE;
        status = call_nt_create(&attributes, access, share, options);
    }
    status
}

fn call_nt_create(
    attributes: &OBJECT_ATTRIBUTES,
    access: FILE_ACCESS_RIGHTS,
    share: FILE_SHARE_MODE,
    options: u32,
) -> Result<File, NTSTATUS> {
    let mut handle: HANDLE = ptr::null_mut();
    let mut io_status = IO_STATUS_BLOCK::default();
    // SAFETY: every pointer is valid for the call: `handle` and `io_status`
    // are live locals; `attributes` points at a fully initialised
    // OBJECT_ATTRIBUTES whose ObjectName borrows a UNICODE_STRING and buffer
    // that outlive the call (the caller's `unicode` and `wide`), and whose
    // RootDirectory is an open handle borrowed from `parent`. No EA buffer and
    // no allocation size are passed.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            attributes,
            &mut io_status,
            ptr::null(),
            0,
            share,
            FILE_OPEN,
            options,
            ptr::null(),
            0,
        )
    };
    if status < 0 {
        return Err(status);
    }
    // SAFETY: NtCreateFile succeeded, so `handle` is a new, open handle that
    // nothing else owns; ownership moves into the OwnedHandle.
    let owned = unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) };
    Ok(File::from(owned))
}

fn set_info<T>(file: &File, class: FILE_INFO_BY_HANDLE_CLASS, info: &T) -> io::Result<()> {
    // SAFETY: `info` is a valid, initialised structure of the type `class`
    // expects (FILE_DISPOSITION_INFO_EX / FILE_DISPOSITION_INFO, both
    // repr(C)), passed with its exact size; the handle is open and owned by
    // `file` for the duration of the call.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle() as HANDLE,
            class,
            (info as *const T).cast::<c_void>(),
            size_of::<T>() as u32,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Role, RootHandles, WalkError, pin};
    use std::fs;
    use std::os::windows::fs::OpenOptionsExt;
    use std::process::Command;

    #[test]
    fn a_junction_on_the_way_is_displaced() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("x.jpg"), b"x").unwrap();
        let root = dir.path().join("root");
        fs::create_dir(&root).unwrap();
        let ok = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("j"))
            .arg(&real)
            .status()
            .unwrap()
            .success();
        assert!(ok, "mklink /J");
        let roots = RootHandles::capture(std::slice::from_ref(&root), false);
        assert!(matches!(
            pin(&roots, &root.join("j").join("x.jpg"), Role::Candidate),
            Err(WalkError::Displaced)
        ));
        assert!(real.join("x.jpg").exists());
    }

    #[test]
    fn a_pinned_candidate_cannot_be_renamed_or_written_until_removed() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("x.jpg");
        fs::write(&f, b"x").unwrap();
        let roots = RootHandles::capture(&[dir.path().to_path_buf()], false);
        let p = pin(&roots, &f, Role::Candidate).unwrap();
        assert!(fs::rename(&f, dir.path().join("y.jpg")).is_err());
        assert!(fs::OpenOptions::new().write(true).open(&f).is_err());
        p.remove().unwrap();
        assert!(!f.exists(), "POSIX semantics: the name is gone at once");
    }

    #[test]
    fn a_file_held_without_delete_sharing_is_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("x.jpg");
        fs::write(&f, b"x").unwrap();
        let _viewer = fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ only
            .open(&f)
            .unwrap();
        let roots = RootHandles::capture(&[dir.path().to_path_buf()], false);
        assert!(matches!(
            pin(&roots, &f, Role::Candidate),
            Err(WalkError::InUse(_))
        ));
    }

    #[test]
    fn a_junction_on_the_way_is_followed_under_follow_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("x.jpg"), b"x").unwrap();
        let root = dir.path().join("root");
        fs::create_dir(&root).unwrap();
        assert!(
            Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(root.join("j"))
                .arg(&real)
                .status()
                .unwrap()
                .success()
        );
        let roots = RootHandles::capture(std::slice::from_ref(&root), true);
        pin(&roots, &root.join("j").join("x.jpg"), Role::Candidate)
            .expect("followed under --follow-symlinks")
            .remove()
            .unwrap();
        assert!(!real.join("x.jpg").exists());
    }

    #[test]
    fn a_wof_compressed_candidate_is_read_and_removed() {
        // WOF (`compact /exe`) compression is a reparse point underneath, but
        // the WOF filter hides the attribute from user mode and serves the
        // data transparently, so imgdedup sees an ordinary file. Pinned here
        // because it is common on Windows (system and app folders). The
        // non-surrogate reopen branch in `open_file` (OneDrive placeholders,
        // which do show the attribute) cannot be created on a CI runner and is
        // covered by the owner's manual OneDrive check (ADR-0024).
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("x.jpg");
        fs::write(&f, vec![b'a'; 1 << 20]).unwrap();
        let ok = Command::new("compact")
            .args(["/c", "/exe:xpress4k"])
            .arg(&f)
            .status()
            .unwrap()
            .success();
        assert!(ok, "compact /exe");
        let roots = RootHandles::capture(&[dir.path().to_path_buf()], false);
        let mut p = pin(&roots, &f, Role::Candidate).expect("accepted");
        let mut buf = Vec::new();
        std::io::Read::read_to_end(p.file_mut(), &mut buf).unwrap();
        assert_eq!(buf.len(), 1 << 20);
        assert!(buf.iter().all(|&b| b == b'a'), "reads return the real data");
        p.remove().unwrap();
        assert!(!f.exists());
    }

    #[test]
    fn a_read_only_file_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("x.jpg");
        fs::write(&f, b"x").unwrap();
        let mut perms = fs::metadata(&f).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&f, perms).unwrap();
        let roots = RootHandles::capture(&[dir.path().to_path_buf()], false);
        pin(&roots, &f, Role::Candidate).unwrap().remove().unwrap();
        assert!(!f.exists());
    }
}
