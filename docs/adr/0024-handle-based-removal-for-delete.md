# ADR-0024: Handle-based removal for `--delete`

- **Status:** accepted
- **Date:** 2026-11-29
- **Deciders:** architect, human owner
- **Related:** issue #171; issue #163 and security advisory GHSA-q47g-83fg-fhxg;
  ADR-0008 (consequence note "a fifth check"); ADR-0009 (trash and delete);
  PRD-0001 FR-11, FR-16, FR-16a

## Context and problem statement

`--apply` re-validates every removal (ADR-0008 checks 1–5). Check 5, the path
guard added for #163, proves that a candidate's and its keeper's paths still
lead where the scan went. But both removal mechanisms then name the file **by
path**, so a brief gap remains between the last check and the removal. Someone
who can write to a directory inside the scan root can, in that gap, re-point a
directory on the path and redirect the removal. Check 5 makes that a narrow
race instead of the minutes-long hashing window, but it is still there.

For the trash nothing more can be done: the OS trash APIs take only a path.
For `--delete` (permanent removal, FR-11), the OS can remove a file relative
to a directory **handle** the tool already holds. A handle opened on a
directory keeps referring to that directory however its path is changed
later. Removing through handles therefore closes the gap for the irreversible
mode, which is the one that needs it most.

Owner decisions (2026-11-29): close it for `--delete` on **Unix and Windows**;
on Unix, use **`rustix`** (safe wrappers, so imgdedup stays free of `unsafe`).
Trash mode is out of scope.

Owner decisions on the reviewed design (2026-11-29): the Windows module may
use `unsafe` (about 40 lines, with `#![deny(unsafe_code)]` everywhere else);
`--delete` removes read-only files on Windows, as `std::fs::remove_file` does;
a new skip reason may be added for a name that no longer matches the verified
file (wording by the product-owner); and the owner will check `--delete` by
hand on a OneDrive folder after implementation.

## Decision drivers

- **Security:** no window in which a `--delete` can act on a file other than
  the one that was just verified, outside the directory it was found in.
- **Safety model unchanged:** every existing check and skip reason still
  holds; a failure still fails closed (file left in place, reported).
- **No `unsafe` in imgdedup** where avoidable (none today).
- **Supply chain:** few, well-maintained, permissively licensed dependencies,
  passing `cargo deny` (`deny.toml`) without exceptions.
- **Portability:** all seven release targets (Linux glibc and musl, macOS,
  Windows x64 and ARM64).

## Considered options

1. **Unix: `rustix` `openat`/`unlinkat`; Windows: `windows-sys` relative
   `NtCreateFile` plus delete-by-handle**, in a small, audited platform module.
   Windows needs `unsafe` FFI there.
2. **`cap-std` on both** (Bytecode Alliance capability-based filesystem API:
   `Dir::open_dir`, `Dir::remove_file`, refusing to escape a directory). Safe
   API on both platforms; a larger dependency tree, and its Windows
   implementation's race properties must be confirmed.
3. **`rustix` on Unix, status quo on Windows** (path guard plus by-path
   delete, residual gap documented). The owner did not choose this.

## Decision outcome

**Chosen option:** option 1. `rustix` on Unix (owner decision); `windows-sys`
on Windows, in one isolated module that is allowed `unsafe`. Option 2 is
rejected for Windows on evidence from the architect review of `cap-primitives`
4.0.3: its Windows `remove_file` resolves the directory handle back to a path,
joins the name, and calls `DeleteFileW` on the result, which re-opens exactly
the gap this ADR closes. It also keeps every open directory locked against
renames (no `FILE_SHARE_DELETE`), and it cannot delete a file the caller has
open. On Unix it would add nothing over `rustix`.

`windows-sys` 0.61 already ships in the binary (via `clap` and `same-file`).
It needs three more features (`Wdk_Foundation`, `Wdk_Storage_FileSystem`,
`Win32_System_IO`) and no new crate. The `unsafe` surface is about 40 lines in
four blocks, each with a SAFETY comment:

- the relative `NtCreateFile`;
- wrapping its handle (`OwnedHandle::from_raw_handle`);
- `SetFileInformationByHandle`;
- `RtlNtStatusToDosError`.

It follows std's own CVE-2022-21658 `remove_dir_all` code (`OBJ_DONT_REPARSE`
with a retry when unsupported, and `FILE_OPEN_REPARSE_POINT`).
`#![deny(unsafe_code)]` goes at the crate root, with `#[allow(unsafe_code)]`
only on that module. `rustix` (`std`, `fs` features) is new to the shipped
graph: on Linux it adds `rustix`, `linux-raw-sys` and `bitflags`; on macOS it
adds `rustix`, `libc` and `errno`. All of them pass `deny.toml`.

### The removal walk

Only `--apply --delete` uses it. Trash mode keeps check 5 and removal by path,
because the OS trash takes only a path.

1. **Capture**, before enumeration and only for `--apply --delete`. Open a
   handle to each scan root as given, following the root itself if the user
   named a link. For a root that is a file, open its parent directory and keep
   the file's name; that name is still opened without following links
   (step 3). Handles are de-duplicated by as-given parent path, so
   `photos/*.jpg` holds one handle, not thousands. Directory and root handles
   share read, write and delete, so the user can still rename or delete the
   tree during a long run. A capture that fails (including running out of file
   descriptors) fails closed for that root: `Unverifiable`.
2. **Walk** the candidate's components below its root (longest as-given
   prefix). They must all be plain names; on Windows, names containing `:` or
   `\` are refused too. Each directory is opened relative to the previous
   handle:
   - Linux: `O_PATH|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC`, so directories with
     execute permission only still work.
   - macOS: `O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC`. A directory with
     execute permission only is then `Unverifiable`, a rare regression,
     documented.
   - Windows: relative `NtCreateFile` with `FILE_OPEN_REPARSE_POINT` and
     `OBJ_CASE_INSENSITIVE`, plus `OBJ_DONT_REPARSE` only together with
     `FILE_OPEN_REPARSE_POINT` (as std does; on an open meant to follow a
     link it would turn every reparse into a failure). A component is refused only
     if it is a **name-surrogate** reparse point (junction or symbolic link; std's
     `file_type().is_symlink()`). Other reparse points, such as OneDrive/Cloud
     Files placeholders and deduplicated files, are accepted, as check 5 and
     `revalidate` accept them today.

   Under `--follow-symlinks`, links inside the tree are followed, which is what
   check 5 trusts under that flag. The walk then only adds that the file
   removed is the file verified and that the root is the captured one: a link
   planted before the walk can still lead outside the tree, exactly as today.
   The **final** component is never followed, in either mode (parity with
   `IsASymlink`).
3. **Open the file** relative to its parent handle:
   - Unix: `O_RDONLY|O_NOFOLLOW|O_NONBLOCK|O_NOCTTY|O_CLOEXEC`, then `fstat`
     must show a regular file. `O_NONBLOCK` stops a FIFO swapped in from
     hanging the run (issue #174).
   - Windows, candidate: `DELETE|FILE_READ_DATA|FILE_READ_ATTRIBUTES|
     SYNCHRONIZE` with `FILE_NON_DIRECTORY_FILE|FILE_SYNCHRONOUS_IO_NONALERT`,
     **shared for read only**. Nobody can then write, rename or delete it
     between the comparison and the removal.
   - A non-surrogate reparse point in the final position (a OneDrive
     placeholder, a WOF-compressed or deduplicated file) is always opened
     again relative to the same parent without the flag, so reads reach its
     data. The first handle's identity (volume serial number and file index,
     via `winapi-util`, already shipped) is taken and the handle closed first,
     since its read-only sharing would refuse the second open's `DELETE`; the
     reopened file must have the same identity.

   The keeper is opened the same way, read-only. On Windows it is held, without
sharing write, until the candidate's removal is done, so its content cannot
change before the removal. It does share delete, so that a hard link to it
opened as the candidate (which needs `DELETE` access) is still reported as
the same file rather than as a sharing violation. (Implementation detail,
2026-11-29.)
4. **Re-validate through these handles.** Checks 3 and 4 (byte-for-byte equal,
   not the same file) run on the handles from step 3, through a shared
   `verify_open_pair`. Check 5's first run stays as an early refusal with its
   own reasons. Its second run is dropped for `--delete`, because the walk
   supersedes it.
5. **Remove.**
   - Unix: `fstatat(parent, name, AT_SYMLINK_NOFOLLOW)` must report the
     verified handle's device and inode, then `unlinkat(parent, name, 0)`.
   - Windows: set the delete disposition on the verified handle
     (`FileDispositionInfoEx` with `DELETE|POSIX_SEMANTICS|
     IGNORE_READONLY_ATTRIBUTE`). Only on `ERROR_INVALID_PARAMETER`,
     `ERROR_NOT_SUPPORTED` or `ERROR_INVALID_FUNCTION` does it fall back to
     `FileDispositionInfo`. Read-only files are deleted, matching
     `std::fs::remove_file` on the pinned toolchain; on the fallback (FAT,
     older builds) a read-only file is `RemovalFailed`.

### Skip reasons

Today's reasons are kept per role:

| Situation | Candidate | Keeper |
|---|---|---|
| An entry on the path is missing | `Vanished` | `KeeperUnusable` |
| A link or non-directory on the way | `PathChanged` | `KeeperPathChanged` |
| The final component is a link | `IsASymlink` | `KeeperIsASymlink` |
| The final component is not a regular file (incl. a FIFO) | `NotARegularFile` | `KeeperUnusable` |
| Unix: the name no longer matches the verified file at removal | new reason, wording a product-owner call; `ENOENT` is `Vanished` | — |
| Windows: the file is open elsewhere without delete sharing | `RemovalFailed` ("in use by another program"), as today | — |
| Windows: delete already pending | `Vanished` | — |
| Read-only file on the fallback path, or `STATUS_CANNOT_DELETE` | `RemovalFailed` | — |
| Any other error | `Unverifiable` | `KeeperUnusable` |

Nothing falls back to removal by path.

### What remains

- **Unix:** `unlinkat` resolves the name once more inside the held parent. To
  swap that entry, a racer needs write and search permission on that very
  directory, and a sticky bit stops them replacing entries they do not own. So
  whatever is unlinked is an entry the racer could already have unlinked
  themselves. No new capability and no data loss beyond what the racer can
  cause directly; at worst the report names a different entry than was
  removed.
- **Windows:** none for the candidate, which is removed by its verified handle.
- **After a component swap** the report shows the path as scanned, while the
  removed file now lives where the directory was moved to (e.g. `sub.old/`).
- **Trash mode** keeps check 5's brief gap.

### Consequences

- Positive: `--delete` can no longer act outside the directory where it found
  the verified file; on Windows it removes exactly that file. Checks 3–4 and
  the removal refer to the same open objects. The FIFO hang (#174) cannot
  occur on the delete path.
- Negative / trade-offs:
  - new shipped dependencies on Unix (`rustix` plus two crates per target);
  - a small `unsafe` module on Windows, testable only in Windows CI;
  - OneDrive, FAT, ReFS and SMB are not exercised by CI and need a manual
    check;
  - macOS runs in CI only after merge, so one full-matrix `workflow_dispatch`
    run before merge is part of verification.
- Follow-ups:
  - ADR-0009 is **partially superseded** (it decided `std::fs::remove_file`
    for `--delete`);
  - ADR-0008's residual-window note, the guide
    (`removing-duplicates-safely.md`, per platform and per mode) and the
    `apply.rs` module, `revalidate` and `PathGuard` docs all change;
  - possibly a note on advisory GHSA-q47g-83fg-fhxg, and a PRD-0001 FR-16b
    (product-owner call).

### Testing

A private hook in the apply loop, at the point after verification and before
removal, lets unit tests change the tree at exactly that moment. It has no
production surface.

On Unix (Linux PR legs, including musl):

- a directory swapped for a link to outside the tree: the verified file is
  removed and the outside file survives;
- a same-content file renamed over the candidate: the identity check refuses
  it;
- the candidate replaced by a symlink;
- a FIFO swapped in, run with a timeout;
- every row of the skip-reason table;
- the root renamed after capture;
- de-duplicated handles for 500 file roots;
- `--follow-symlinks`;
- a directory with execute permission only (Linux).

On Windows (x64 and ARM64 PR legs):

- a junction swap;
- no write or delete sharing, proved by a rename of the candidate failing;
- a foreign handle without delete sharing gives `RemovalFailed`;
- a read-only file;
- POSIX semantics;
- the disposition fallback;
- symbolic links where the runner has the privilege.

## Pros and cons of the options

### Option 1 — `rustix` + `windows-sys`

- Good: exact control of flags and semantics on both platforms; `rustix`
  (Unix) is safe (in the lockfile today only as a dev-dependency, via
  `tempfile`); `windows-sys` 0.61 already ships in the binary (via `clap`,
  `same-file` and `walkdir`).
- Bad: Windows needs `unsafe` (`NtCreateFile` with a root directory handle,
  `SetFileInformationByHandle`), with its own review and test burden; it can
  only be exercised in CI on Windows.

### Option 2 — `cap-std`

- Good: one safe, cross-platform API built for exactly this "stay inside this
  directory" problem.
- Bad: about 10–12 new shipped crates; on Windows it removes by re-resolving a
  full path (`DeleteFileW`), locks open directories against renames, cannot
  delete an open file, and follows links inside its sandbox by default. It
  fails the decision's core requirement on Windows. (Architect review of
  `cap-primitives` 4.0.3 source.)

### Option 3 — Unix only

- Good: smallest change.
- Bad: leaves the by-path gap on Windows; not the owner's choice.

## Links

- ADR-0008, consequence note "a fifth check: the path itself (2026-11-29)".
- `openat(2)`, `unlinkat(2)`, `fstatat(2)`; Windows `NtCreateFile`
  (`OBJECT_ATTRIBUTES.RootDirectory`), `FILE_DISPOSITION_INFO_EX`.
