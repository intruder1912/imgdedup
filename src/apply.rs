//! Apply stage — remove non-keepers, safely (FR-10, FR-16, NFR-1).
//!
//! This is the first stage that mutates the filesystem, so it is built around
//! one rule: **a removal only ever happens for a file that has just been
//! re-proved removable**. The scan-time byte verify (TASK-0304) is not enough —
//! the tree can change between the scan and the apply — so every candidate is
//! re-validated immediately before it is removed. That check is a TOCTOU
//! defense, not a repeat of the scan (ADR-0008).
//!
//! The removal mechanism is injected via [`Remover`] so that TASK-0310 can add
//! permanent deletion by swapping the implementation rather than duplicating
//! this logic, and so the safety rules can be unit-tested without touching a
//! real trash can.
//!
//! **The trash removes by path; `--delete` does not.** A path is the only
//! interface the OS trash offers, so for `--apply` a single unavoidable gap
//! remains between the last check — the [`PathGuard`] re-check that follows
//! `revalidate` — and the removal itself, and the OS trash would accept a
//! directory swapped in during that gap. `--apply --delete` removes through
//! the scan roots' directory handles instead (ADR-0024, [`crate::pinned`]):
//! the file is verified through the handle it is removed by (Windows), or
//! unlinked inside the held parent directory after an identity check (Unix).
//!
//! **Re-validation re-reads the keeper once per candidate.** A group of ten
//! duplicates of a 50 MB file therefore reads about a gigabyte at apply time.
//! That is a deliberate trade: byte-exactness on the irreversible path is worth
//! more than the I/O, and hashing instead would reintroduce the
//! trust-the-hash-alone problem FR-4 exists to avoid.
//!
//! **A failure never escalates.** If a removal fails, the file is reported and
//! skipped and the run continues; the tool never falls back from trashing to
//! permanent deletion (ADR-0009). Permanent removal happens only when the user
//! explicitly asks for it.

use std::fmt;
use std::fs;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use crate::engine::{DuplicateGroup, files_equal_handles};
use crate::pinned::{self, RemoveError, Role, RootHandles, WalkError};
use crate::regular_file::{is_not_regular, open_regular};

/// How a file is removed. Injected so the apply logic is shared between
/// `--apply` (trash) and `--apply --delete` (permanent), and mockable in tests.
pub trait Remover {
    /// Remove `path`. Returning `Err` must leave the file in place.
    fn remove(&self, path: &Path) -> io::Result<()>;

    /// The scan roots' handles, when this remover removes through them
    /// instead of by path (ADR-0024: `--delete`). `None` for removal by path.
    fn pinned(&self) -> Option<&RootHandles> {
        None
    }
}

/// Moves files to the OS trash / recycle bin (ADR-0009, FR-10).
///
/// Holds a configured [`trash::TrashContext`] rather than calling the crate's
/// free function, because the macOS default is not usable for a CLI — see
/// [`TrashRemover::new`].
pub struct TrashRemover {
    ctx: trash::TrashContext,
}

impl TrashRemover {
    pub fn new() -> Self {
        #[allow(unused_mut)]
        let mut ctx = trash::TrashContext::default();

        // macOS: the crate defaults to `DeleteMethod::Finder`, which runs
        // `osascript` to ask Finder to do the delete. That requires macOS
        // Automation permission, and when the prompt cannot be answered — any
        // non-interactive shell, an SSH session, CI — the call **blocks
        // indefinitely** rather than failing. A CLI that hangs forever on
        // `--apply` is worse than one that reports an error, and ADR-0009's
        // fail-safe design assumes a trash failure *returns*.
        //
        // `NsFileManager` calls `trashItemAtURL` directly, needs no extra
        // permission, and is faster. The documented trade-off is that "Put
        // Back" may not appear in Finder's context menu on some systems (a
        // macOS bug, not a crate one); the file is still in the Trash and
        // still recoverable by hand, which is what FR-10 requires.
        #[cfg(target_os = "macos")]
        {
            use trash::macos::{DeleteMethod, TrashContextExtMacos};
            ctx.set_delete_method(DeleteMethod::NsFileManager);
        }

        Self { ctx }
    }
}

impl Default for TrashRemover {
    fn default() -> Self {
        Self::new()
    }
}

impl Remover for TrashRemover {
    fn remove(&self, path: &Path) -> io::Result<()> {
        // The trash crate's error type carries platform detail we surface
        // verbatim in the skip reason; there is deliberately no fallback to
        // std::fs::remove_file here (NFR-1, ADR-0009).
        self.ctx
            .delete(path)
            .map_err(|e| io::Error::other(e.to_string()))
    }
}

/// Permanently removes files, with no trash indirection (FR-11, ADR-0009).
///
/// Reached only via `--apply --delete`; the CLI layer rejects `--delete` on its
/// own before any filesystem call is made. Nothing else in the crate may
/// construct this — a trash failure must never be retried as a deletion
/// (NFR-1), which is why the escalation lives nowhere in the executor.
///
/// Removes through the scan roots' handles, never by path (ADR-0024): the
/// apply loop walks to each file, verifies it through the open handle and
/// removes exactly that file. [`Remover::remove`] is therefore never used.
pub struct DeleteRemover {
    roots: RootHandles,
}

impl DeleteRemover {
    /// `roots` must be captured before enumeration (ADR-0024, step 1).
    pub fn new(roots: RootHandles) -> Self {
        Self { roots }
    }
}

impl Remover for DeleteRemover {
    fn remove(&self, _path: &Path) -> io::Result<()> {
        // Unreachable: `apply` takes the handle path whenever `pinned()` is
        // set. Fail closed rather than fall back to removal by path.
        Err(io::Error::other(
            "internal: --delete removes through directory handles, never by path",
        ))
    }

    fn pinned(&self) -> Option<&RootHandles> {
        Some(&self.roots)
    }
}

/// Why a candidate was not removed. Every variant means the file is still on
/// disk, untouched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// The candidate no longer exists (already removed, or removed by someone
    /// else since the scan). Not an error — this is what makes a re-run a
    /// no-op (FR-12).
    Vanished,
    /// The candidate is no longer a regular file — most importantly, it may
    /// have been swapped for a symlink since the scan (ADR-0008).
    NotARegularFile,
    /// The candidate is a symlink. Reachable when the scan ran with
    /// `--follow-symlinks`, which enumerates the link path itself: the tool
    /// never unlinks a symlink standing in for a scanned file, because the user
    /// asked about the target, not the link.
    IsASymlink,
    /// The file being kept is itself a symlink (reachable under
    /// `--follow-symlinks`). Its target is a real file somewhere, but this
    /// candidate was matched against a link, so nothing is removed for it.
    KeeperIsASymlink,
    /// The engine handed the keeper's own path back as a removal candidate.
    /// Impossible by construction, so this means an invariant broke — recorded
    /// rather than silently skipped so it is visible in the output.
    KeeperInRemovableSet,
    /// The keeper this candidate was verified against is gone or is no longer a
    /// regular file. Removing the candidate could destroy the last copy.
    KeeperUnusable,
    /// The candidate is no longer byte-for-byte identical to its keeper.
    ContentChanged,
    /// The candidate and the keeper are now the same physical file (a hard link
    /// created since the scan). Removing it would delete one of the keeper's
    /// own names (FR-17).
    SameFileAsKeeper,
    /// A directory on the candidate's path changed since the scan: the path
    /// no longer resolves to where it was scanned (a directory moved, or
    /// replaced by a symbolic link or junction), so removing "this path" could
    /// remove a different file. Issue #163; see [`PathGuard`].
    PathChanged,
    /// The same, for the file being kept: it no longer resolves to where the
    /// scan found it, so it is not the copy the scan chose to keep.
    KeeperPathChanged,
    /// Re-validation itself could not be completed (an I/O error while
    /// comparing). Fail closed: no removal.
    Unverifiable(String),
    /// Re-validation passed but the removal failed. The file is still there.
    RemovalFailed(String),
    /// `--delete` on Unix (ADR-0024): between verifying the file and removing
    /// it, its name came to refer to a different file, so nothing was
    /// removed. (Unix cannot remove an open file by its handle; the name is
    /// checked against the verified file first.)
    ReplacedAfterVerification,
}

impl fmt::Display for SkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SkipReason::Vanished => write!(f, "no longer exists"),
            SkipReason::NotARegularFile => write!(f, "no longer a regular file"),
            SkipReason::IsASymlink => write!(
                f,
                "is a symbolic link; symlinks are never removed, only their targets are compared"
            ),
            SkipReason::KeeperIsASymlink => write!(
                f,
                "the file being kept is a symbolic link; symlinks are never removed"
            ),
            SkipReason::KeeperInRemovableSet => write!(
                f,
                "internal invariant violated: the file to keep was also listed for removal"
            ),
            SkipReason::KeeperUnusable => write!(f, "the file to keep is missing or unusable"),
            SkipReason::ContentChanged => write!(f, "content changed since the scan"),
            SkipReason::SameFileAsKeeper => {
                write!(f, "now hard-linked to the file being kept")
            }
            SkipReason::PathChanged => write!(
                f,
                "a directory on its path changed since the scan (moved, or replaced by a link)"
            ),
            SkipReason::KeeperPathChanged => write!(
                f,
                "a directory on the kept file's path changed since the scan (moved, or replaced by a link)"
            ),
            SkipReason::Unverifiable(e) => write!(f, "could not be re-verified: {e}"),
            SkipReason::RemovalFailed(e) => write!(f, "removal failed: {e}"),
            SkipReason::ReplacedAfterVerification => {
                write!(f, "replaced by a different file after it was verified")
            }
        }
    }
}

/// A candidate that was left in place, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipRecord {
    pub path: PathBuf,
    pub reason: SkipReason,
}

/// What the run did to the files — the `mode` the output reports (FR-14).
///
/// Kept separate from the CLI flags so the formatters describe what *happened*
/// rather than re-deriving it from what was asked for: a run that refuses to
/// act must not report itself as having acted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionMode {
    /// Nothing was touched (the default).
    DryRun,
    /// Non-keepers were moved to the OS trash (`--apply`).
    Trash,
    /// Non-keepers were permanently removed (`--apply --delete`).
    Delete,
}

impl ActionMode {
    /// The stable string used in the JSON `mode` field.
    pub fn as_str(self) -> &'static str {
        match self {
            ActionMode::DryRun => "dry-run",
            ActionMode::Trash => "trash",
            ActionMode::Delete => "delete",
        }
    }

    /// Past-tense verb for the human report, e.g. "trashed".
    pub fn past_tense(self) -> &'static str {
        match self {
            // Unreachable: the report suppresses the whole section in a dry
            // run, and a dry run never produces removals to describe.
            ActionMode::DryRun => "would have removed",
            ActionMode::Trash => "trashed",
            ActionMode::Delete => "deleted",
        }
    }
}

/// What the apply stage did. Every candidate lands in exactly one of the two
/// lists, so `removed.len() + skipped.len()` is the number of files considered.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub removed: Vec<PathBuf>,
    pub skipped: Vec<SkipRecord>,
}

/// Re-validate a candidate immediately before removing it (FR-16, AC-17).
///
/// Returns `Ok(())` only when removing `candidate` is provably safe: it still
/// exists as a regular file, the keeper still exists as a regular file, the two
/// are still byte-for-byte identical, and they are not the same physical file.
/// Anything else — including an I/O error during the check — is a skip.
fn revalidate(keeper: &Path, candidate: &Path) -> Result<(), SkipReason> {
    // Every check below is driven from handles this function opened, not from
    // repeated path lookups. A path can be re-pointed between two lookups, so
    // checking metadata by path and then comparing bytes by path would prove
    // two things about possibly-different files. Opening once and asking the
    // open file its metadata and identity keeps all four checks consistent.
    //
    // A residual window remains and cannot be closed: between the last check
    // (the `PathGuard` re-check `apply` runs after this function) and the
    // `remove` call — which is by path, because that is the only interface
    // the OS trash offers — the path can still be re-pointed. What this
    // narrows it to is that gap, rather than spanning a whole byte-for-byte
    // comparison of a possibly multi-gigabyte file.

    // symlink_metadata, not metadata: a symlink swapped in since the scan must
    // be detected, not followed (ADR-0008). This is also the only check that
    // must be by path — an open handle has already resolved the link.
    let cand_link_meta = match fs::symlink_metadata(candidate) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(SkipReason::Vanished),
        Err(e) => return Err(SkipReason::Unverifiable(e.to_string())),
    };
    if cand_link_meta.is_symlink() {
        // Reachable under --follow-symlinks, where enumeration yields the link
        // path itself. Removing it would unlink the link, not the duplicate the
        // user was shown.
        return Err(SkipReason::IsASymlink);
    }
    if !cand_link_meta.is_file() {
        return Err(SkipReason::NotARegularFile);
    }

    let keeper_link_meta = match fs::symlink_metadata(keeper) {
        Ok(m) => m,
        Err(_) => return Err(SkipReason::KeeperUnusable),
    };
    if keeper_link_meta.is_symlink() {
        return Err(SkipReason::KeeperIsASymlink);
    }
    if !keeper_link_meta.is_file() {
        return Err(SkipReason::KeeperUnusable);
    }

    // `open_regular`, not `File::open` (issue #174): a FIFO swapped in since
    // the type checks above would otherwise block this open forever; the
    // type is re-checked on the open handle.
    let mut cand_file = open_regular(candidate).map_err(candidate_open_error)?;
    let mut keeper_file = match open_regular(keeper) {
        Ok(f) => f,
        Err(_) => return Err(SkipReason::KeeperUnusable),
    };

    verify_open_pair(&mut keeper_file, &mut cand_file)
}

/// Checks 3 and 4 of ADR-0008 on two files that are already open: not the
/// same file, and byte-for-byte equal. Shared by the trash path
/// ([`revalidate`]) and the `--delete` handle path (ADR-0024, step 4).
fn verify_open_pair(keeper_file: &mut File, cand_file: &mut File) -> Result<(), SkipReason> {
    // Identity from the open handles: a hard link created between scan and
    // apply would pass the byte comparison while meaning the candidate *is* the
    // keeper. The engine never proposes hard-linked siblings for removal
    // (FR-17), and that promise has to hold at apply time too — this is also
    // what makes overlapping or repeated scan roots safe.
    match (
        same_file::Handle::from_file(keeper_file.try_clone().map_err(unverifiable)?),
        same_file::Handle::from_file(cand_file.try_clone().map_err(unverifiable)?),
    ) {
        (Ok(k), Ok(c)) if k == c => return Err(SkipReason::SameFileAsKeeper),
        (Err(e), _) | (_, Err(e)) => return Err(SkipReason::Unverifiable(e.to_string())),
        _ => {}
    }

    match files_equal_handles(keeper_file, cand_file) {
        Ok(true) => Ok(()),
        Ok(false) => Err(SkipReason::ContentChanged),
        Err(e) => Err(SkipReason::Unverifiable(e.to_string())),
    }
}

/// Where each scan root resolved to when the run started, so a removal can
/// prove its path still leads where the scan went (issue #163).
///
/// [`revalidate`] checks the file at the end of a path; this checks the path
/// itself. Without it, a directory on the path that is moved or replaced by a
/// symbolic link (or, on Windows, a junction) after the scan redirects the
/// removal to a same-named file elsewhere — and the byte check cannot catch
/// that when the keeper's content matches the redirected file.
///
/// Built by [`PathGuard::capture`] *before* enumeration starts: a root that
/// resolved somewhere else by then was already that way when the scan walked
/// it. At removal time, for the candidate and for its keeper:
///
/// - the scan root (the longest one containing the path, as given) must still
///   resolve to the same real path;
/// - without `--follow-symlinks`, the path's parent directory must resolve to
///   exactly that real root joined with the path's as-walked remainder. A scan
///   that does not follow links never reaches a file through one, so any link
///   below the root was put there after the scan. With `--follow-symlinks`
///   links inside the tree are legitimate by the user's choice, so only the
///   root is checked.
///
/// Fails closed: a path under no root is refused as moved, and a path that
/// cannot be resolved at all (some virtual or RAM-disk filesystems on Windows
/// refuse `canonicalize`) is refused as unverifiable — never reported as
/// "changed" when it merely could not be checked. One narrow gap remains
/// between the last check and the removal, because removal is by path (see
/// the module doc).
///
/// Not unit-tested on Windows: a swapped-in junction is caught because
/// `canonicalize` resolves reparse points, the same as symlinks on Unix.
pub struct PathGuard {
    /// Each root as given, with its real path at capture time (or why it
    /// could not be resolved).
    roots: Vec<(PathBuf, Result<PathBuf, String>)>,
    follow_symlinks: bool,
}

/// Why [`PathGuard::check`] refused a path.
#[derive(Debug, PartialEq, Eq)]
enum Displaced {
    /// The path now leads somewhere other than where it was scanned.
    Moved,
    /// The path could not be resolved, so where it leads is unknown.
    Unresolvable(String),
    /// The same, because something on the path does not exist (any more).
    Missing(String),
}

impl PathGuard {
    /// Resolve every scan root now. Call before enumeration.
    pub fn capture(roots: &[PathBuf], follow_symlinks: bool) -> Self {
        Self {
            roots: roots
                .iter()
                .map(|r| (r.clone(), fs::canonicalize(r).map_err(|e| e.to_string())))
                .collect(),
            follow_symlinks,
        }
    }

    /// Whether `path` still leads to where the scan found it.
    fn check(&self, path: &Path) -> Result<(), Displaced> {
        let unresolvable = |what: &Path, e: &io::Error| {
            let msg = format!("could not resolve {}: {e}", what.display());
            if e.kind() == io::ErrorKind::NotFound {
                Displaced::Missing(msg)
            } else {
                Displaced::Unresolvable(msg)
            }
        };
        let Some((given, real_root)) = self
            .roots
            .iter()
            .filter(|(given, _)| path.starts_with(given))
            .max_by_key(|(given, _)| given.components().count())
        else {
            return Err(Displaced::Moved);
        };
        let real_root = real_root.as_ref().map_err(|e| {
            Displaced::Unresolvable(format!("could not resolve {}: {e}", given.display()))
        })?;
        let now = fs::canonicalize(given).map_err(|e| unresolvable(given, &e))?;
        if now != *real_root {
            return Err(Displaced::Moved);
        }
        if self.follow_symlinks {
            return Ok(());
        }
        let expected = expected_parent(given, real_root, path).ok_or(Displaced::Moved)?;
        let parent = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let actual = fs::canonicalize(parent).map_err(|e| unresolvable(parent, &e))?;
        if actual == expected {
            Ok(())
        } else {
            Err(Displaced::Moved)
        }
    }

    /// Both paths of a removal. The keeper is checked first so the
    /// candidate's check is the one nearest the removal; if both fail, the
    /// candidate's own problem is the one reported.
    ///
    /// `before_revalidate`: on the first run, a path that merely no longer
    /// exists is let through, so `revalidate` reports it with its routine
    /// reason (`Vanished` / `KeeperUnusable`) rather than as unverifiable.
    fn check_pair(
        &self,
        keeper: &Path,
        candidate: &Path,
        before_revalidate: bool,
    ) -> Result<(), SkipReason> {
        let settle = |r: Result<(), Displaced>| match r {
            Err(Displaced::Missing(_)) if before_revalidate => Ok(()),
            Err(Displaced::Missing(e)) => Err(Displaced::Unresolvable(e)),
            other => other,
        };
        let keeper = settle(self.check(keeper));
        match settle(self.check(candidate)) {
            Err(Displaced::Moved) => return Err(SkipReason::PathChanged),
            Err(Displaced::Unresolvable(e) | Displaced::Missing(e)) => {
                return Err(SkipReason::Unverifiable(e));
            }
            Ok(()) => {}
        }
        match keeper {
            Ok(()) => Ok(()),
            Err(Displaced::Moved) => Err(SkipReason::KeeperPathChanged),
            Err(Displaced::Unresolvable(e) | Displaced::Missing(e)) => Err(
                SkipReason::Unverifiable(format!("the kept file's path: {e}")),
            ),
        }
    }
}

/// The real directory `path`'s parent must resolve to: the real root joined
/// with the part of `path` below the root as given. `None` if `path` is not
/// under `given`.
fn expected_parent(given: &Path, real_root: &Path, path: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(given).ok()?;
    real_root.join(rest).parent().map(Path::to_path_buf)
}

/// The skip reason for a path [`pinned::pin`] could not open, per role
/// (ADR-0024, "Skip reasons"): today's reasons, kept.
fn walk_skip(role: Role, e: WalkError) -> SkipReason {
    match (role, e) {
        (Role::Candidate, WalkError::Missing) => SkipReason::Vanished,
        (Role::Candidate, WalkError::Displaced) => SkipReason::PathChanged,
        (Role::Candidate, WalkError::FinalIsLink) => SkipReason::IsASymlink,
        (Role::Candidate, WalkError::NotRegular) => SkipReason::NotARegularFile,
        (Role::Candidate, WalkError::InUse(e)) => {
            SkipReason::RemovalFailed(format!("in use by another program: {e}"))
        }
        (Role::Candidate, WalkError::Io(e)) => SkipReason::Unverifiable(e.to_string()),
        (Role::Keeper, WalkError::Displaced) => SkipReason::KeeperPathChanged,
        (Role::Keeper, WalkError::FinalIsLink) => SkipReason::KeeperIsASymlink,
        (Role::Keeper, _) => SkipReason::KeeperUnusable,
    }
}

fn remove_skip(e: RemoveError) -> SkipReason {
    match e {
        RemoveError::Missing => SkipReason::Vanished,
        RemoveError::Replaced => SkipReason::ReplacedAfterVerification,
        RemoveError::Io(e) => SkipReason::RemovalFailed(e.to_string()),
    }
}

/// Why the candidate could not be opened for re-validation. A non-regular file
/// can only reach this through a race (the type checks above see one already
/// in place), so the mapping is pinned by its own unit test.
fn candidate_open_error(e: io::Error) -> SkipReason {
    if e.kind() == io::ErrorKind::NotFound {
        SkipReason::Vanished
    } else if is_not_regular(&e) {
        SkipReason::NotARegularFile
    } else {
        SkipReason::Unverifiable(e.to_string())
    }
}

fn unverifiable(e: io::Error) -> SkipReason {
    SkipReason::Unverifiable(e.to_string())
}

/// What the executor did to one candidate, reported the moment it happens.
///
/// Streamed rather than only returned because a process killed partway through
/// an irreversible run would otherwise leave the user with no record of what
/// was destroyed — the final report never gets printed.
pub enum Event<'a> {
    Removed(&'a Path),
    Skipped(&'a Path, &'a SkipReason),
}

/// Remove the non-keepers of every group, re-validating each one first.
///
/// The keeper is never passed to the remover, so a group can never be emptied
/// (NFR-1). Groups are walked in the canonical order the engine produced, so an
/// apply visits files in the same order the dry run reported them.
///
/// `mode` is only used to record the `apply` tracing span's `mode` field
/// (ADR-0017, TASK-0338) — it never changes behavior here; the actual
/// mechanism is entirely determined by `remover`. Callers always pass the
/// same `mode`/`remover` pair they already compute together (never
/// [`ActionMode::DryRun`], which never reaches this function at all).
pub fn apply(
    guard: &PathGuard,
    groups: &[DuplicateGroup],
    mode: ActionMode,
    remover: &dyn Remover,
    on_event: &mut dyn FnMut(Event<'_>),
) -> ApplyOutcome {
    apply_inner(guard, groups, mode, remover, on_event, &mut |_| {})
}

/// [`apply`], with `verified` called after a candidate has passed every check
/// and right before it is removed, on both removal paths. Tests use it
/// to change the tree at exactly that moment; production passes a no-op.
fn apply_inner(
    guard: &PathGuard,
    groups: &[DuplicateGroup],
    mode: ActionMode,
    remover: &dyn Remover,
    on_event: &mut dyn FnMut(Event<'_>),
    verified: &mut dyn FnMut(&Path),
) -> ApplyOutcome {
    // ADR-0017 (TASK-0338): this stage's own span. `mode` and `groups` are
    // known up front; `removed`/`skipped` are only known once every group
    // has been walked, so they are `Empty` and recorded just before
    // returning. `mode` is a fixed, small enum string (never a path), and
    // `mode.as_str()` is recorded via ordinary string `Value`, not `%`
    // (Display) formatting of anything user-controlled (ADR-0017 §6).
    let apply_span = tracing::info_span!(
        "apply",
        mode = mode.as_str(),
        groups = groups.len(),
        removed = tracing::field::Empty,
        skipped = tracing::field::Empty,
    );
    let _apply_guard = apply_span.enter();

    let mut outcome = ApplyOutcome::default();

    for group in groups {
        for candidate in &group.removable {
            // Defense in depth: the engine guarantees a keeper is never in
            // `removable`, but this is the last code before an irreversible
            // action, so it does not take that on trust.
            if candidate.path == group.keeper.path {
                // Impossible by construction. Recorded rather than skipped
                // silently — and deliberately *not* a panic: aborting here
                // would leave a half-applied tree with no report at all, which
                // is the worst outcome on an irreversible path.
                on_event(Event::Skipped(
                    &candidate.path,
                    &SkipReason::KeeperInRemovableSet,
                ));
                outcome.skipped.push(SkipRecord {
                    path: candidate.path.clone(),
                    reason: SkipReason::KeeperInRemovableSet,
                });
                continue;
            }

            // The path checks run twice: before the byte comparison, so a
            // redirected path is never even opened (nor its content compared
            // with the keeper), and again after it, right before the removal,
            // so the window between the last check and `remove` is as small as
            // removal by path allows (issue #163).
            // `--delete` removes through the scan roots' handles (ADR-0024):
            // the early path check, then the walk, the comparison through the
            // walked handles, and removal of exactly the verified file. The
            // second path check is not needed there: the walk supersedes it.
            if let Some(roots) = remover.pinned() {
                let result = guard
                    .check_pair(&group.keeper.path, &candidate.path, true)
                    .and_then(|()| {
                        let mut cand = pinned::pin(roots, &candidate.path, Role::Candidate)
                            .map_err(|e| walk_skip(Role::Candidate, e))?;
                        let mut keeper = pinned::pin(roots, &group.keeper.path, Role::Keeper)
                            .map_err(|e| walk_skip(Role::Keeper, e))?;
                        verify_open_pair(keeper.file_mut(), cand.file_mut())?;
                        verified(&candidate.path);
                        let removed = cand.remove().map_err(remove_skip);
                        drop(keeper);
                        removed
                    });
                match result {
                    Ok(()) => {
                        on_event(Event::Removed(&candidate.path));
                        outcome.removed.push(candidate.path.clone());
                    }
                    Err(reason) => {
                        on_event(Event::Skipped(&candidate.path, &reason));
                        outcome.skipped.push(SkipRecord {
                            path: candidate.path.clone(),
                            reason,
                        });
                    }
                }
                continue;
            }

            let checked = guard
                .check_pair(&group.keeper.path, &candidate.path, true)
                .and_then(|()| revalidate(&group.keeper.path, &candidate.path))
                .and_then(|()| guard.check_pair(&group.keeper.path, &candidate.path, false));
            if let Err(reason) = checked {
                on_event(Event::Skipped(&candidate.path, &reason));
                outcome.skipped.push(SkipRecord {
                    path: candidate.path.clone(),
                    reason,
                });
                continue;
            }

            verified(&candidate.path);
            match remover.remove(&candidate.path) {
                Ok(()) => {
                    on_event(Event::Removed(&candidate.path));
                    outcome.removed.push(candidate.path.clone());
                }
                Err(e) => {
                    let reason = SkipReason::RemovalFailed(e.to_string());
                    on_event(Event::Skipped(&candidate.path, &reason));
                    outcome.skipped.push(SkipRecord {
                        path: candidate.path.clone(),
                        reason,
                    });
                }
            }
        }
    }

    apply_span.record("removed", outcome.removed.len());
    apply_span.record("skipped", outcome.skipped.len());

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::FileRec;
    use std::cell::RefCell;
    use std::fs::File;
    use std::io::Write;

    /// Records what it was asked to remove instead of touching the filesystem,
    /// so the safety rules can be tested without a real trash can. Paths in
    /// `fail` are refused, leaving the file in place — the trash-unavailable
    /// case ADR-0009 requires us to survive.
    struct MockRemover {
        calls: RefCell<Vec<PathBuf>>,
        fail: Vec<PathBuf>,
    }

    impl MockRemover {
        fn new() -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                fail: Vec::new(),
            }
        }

        fn failing_on(paths: Vec<PathBuf>) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                fail: paths,
            }
        }

        fn calls(&self) -> Vec<PathBuf> {
            self.calls.borrow().clone()
        }
    }

    impl Remover for MockRemover {
        fn remove(&self, path: &Path) -> io::Result<()> {
            self.calls.borrow_mut().push(path.to_path_buf());
            if self.fail.iter().any(|p| p == path) {
                return Err(io::Error::other("mock trash unavailable"));
            }
            fs::remove_file(path)
        }
    }

    fn write(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.path().join(name);
        let mut f = File::create(&p).expect("create");
        f.write_all(bytes).expect("write");
        p
    }

    fn rec(path: &Path) -> FileRec {
        let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        FileRec::new_for_test(path.to_path_buf(), size, None)
    }

    /// The guard `main.rs` builds, for a scan rooted at the test's tempdir.
    fn guard(dir: &tempfile::TempDir) -> PathGuard {
        PathGuard::capture(&[dir.path().to_path_buf()], false)
    }

    fn group(keeper: &Path, removable: &[&Path]) -> DuplicateGroup {
        DuplicateGroup {
            keeper: rec(keeper),
            removable: removable.iter().map(|p| rec(p)).collect(),
            protected: Vec::new(),
        }
    }

    #[test]
    fn removes_non_keepers_and_never_touches_the_keeper() {
        // AC-3 / NFR-1: the core promise. The keeper must survive and must
        // never even be offered to the remover.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup1 = write(&dir, "dup1.jpg", b"DUPE");
        let dup2 = write(&dir, "dup2.jpg", b"DUPE");

        let mock = MockRemover::new();
        let out = apply(
            &guard(&dir),
            &[group(&keeper, &[&dup1, &dup2])],
            ActionMode::Trash,
            &mock,
            &mut |_| {},
        );

        assert_eq!(out.removed, vec![dup1.clone(), dup2.clone()]);
        assert!(
            out.skipped.is_empty(),
            "nothing to skip; got {:?}",
            out.skipped
        );
        assert!(keeper.exists(), "the keeper must never be removed");
        assert!(
            !mock.calls().contains(&keeper),
            "the keeper must never be passed to the remover"
        );
    }

    #[test]
    fn skips_a_candidate_that_vanished_since_the_scan() {
        // FR-12 idempotence rests on this: a second apply finds the files gone
        // and does nothing, rather than erroring.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup = write(&dir, "dup.jpg", b"DUPE");
        let g = group(&keeper, &[&dup]);
        fs::remove_file(&dup).unwrap();

        let mock = MockRemover::new();
        let out = apply(&guard(&dir), &[g], ActionMode::Trash, &mock, &mut |_| {});

        assert!(out.removed.is_empty());
        assert_eq!(out.skipped.len(), 1);
        assert_eq!(out.skipped[0].reason, SkipReason::Vanished);
        assert!(mock.calls().is_empty(), "a vanished file is never removed");
    }

    #[test]
    fn skips_a_candidate_whose_content_changed_since_the_scan() {
        // AC-17: the whole point of re-validating. The scan proved these equal;
        // by apply time they are not, so the removal must not happen.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup = write(&dir, "dup.jpg", b"DUPE");
        let g = group(&keeper, &[&dup]);
        write(&dir, "dup.jpg", b"CHANGED!");

        let mock = MockRemover::new();
        let out = apply(&guard(&dir), &[g], ActionMode::Trash, &mock, &mut |_| {});

        assert!(out.removed.is_empty());
        assert_eq!(out.skipped[0].reason, SkipReason::ContentChanged);
        assert!(dup.exists(), "a changed file must be left alone");
        assert!(mock.calls().is_empty());
    }

    #[test]
    fn skips_when_the_keeper_disappeared_before_the_apply() {
        // Removing the candidate here could destroy the last copy of the
        // content — exactly the outcome NFR-1 forbids.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup = write(&dir, "dup.jpg", b"DUPE");
        let g = group(&keeper, &[&dup]);
        fs::remove_file(&keeper).unwrap();

        let mock = MockRemover::new();
        let out = apply(&guard(&dir), &[g], ActionMode::Trash, &mock, &mut |_| {});

        assert_eq!(out.skipped[0].reason, SkipReason::KeeperUnusable);
        assert!(dup.exists(), "the last copy must survive");
        assert!(mock.calls().is_empty());
    }

    #[test]
    fn a_removal_failure_is_reported_and_never_escalates() {
        // ADR-0009: no desktop trash on a headless box is a per-file skip, not
        // a reason to delete permanently. The file must still be there, and the
        // rest of the run must continue.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let stubborn = write(&dir, "stubborn.jpg", b"DUPE");
        let ordinary = write(&dir, "ordinary.jpg", b"DUPE");

        let mock = MockRemover::failing_on(vec![stubborn.clone()]);
        let out = apply(
            &guard(&dir),
            &[group(&keeper, &[&stubborn, &ordinary])],
            ActionMode::Trash,
            &mock,
            &mut |_| {},
        );

        assert_eq!(out.removed, vec![ordinary.clone()], "the run continues");
        assert_eq!(out.skipped.len(), 1);
        assert!(matches!(
            out.skipped[0].reason,
            SkipReason::RemovalFailed(_)
        ));
        assert!(stubborn.exists(), "a failed removal must leave the file");
        assert_eq!(
            mock.calls().iter().filter(|p| **p == stubborn).count(),
            1,
            "no retry, and above all no second mechanism"
        );
    }

    #[test]
    fn a_second_apply_over_the_same_groups_does_nothing() {
        // AC-5 / FR-12 idempotence, end to end through the executor.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup = write(&dir, "dup.jpg", b"DUPE");
        let groups = vec![group(&keeper, &[&dup])];

        let first = apply(
            &guard(&dir),
            &groups,
            ActionMode::Trash,
            &MockRemover::new(),
            &mut |_| {},
        );
        assert_eq!(first.removed.len(), 1);

        let mock = MockRemover::new();
        let second = apply(&guard(&dir), &groups, ActionMode::Trash, &mock, &mut |_| {});

        assert!(second.removed.is_empty(), "nothing left to remove");
        assert_eq!(second.skipped[0].reason, SkipReason::Vanished);
        assert!(mock.calls().is_empty());
        assert!(keeper.exists());
    }

    #[test]
    fn a_group_with_no_removable_files_does_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"ALONE");

        let mock = MockRemover::new();
        let out = apply(
            &guard(&dir),
            &[group(&keeper, &[])],
            ActionMode::Trash,
            &mock,
            &mut |_| {},
        );

        assert_eq!(out, ApplyOutcome::default());
        assert!(mock.calls().is_empty());
        assert!(keeper.exists());
    }

    #[test]
    fn every_candidate_is_accounted_for_exactly_once() {
        // The reporting layer relies on this: removed + skipped covers every
        // file the run considered, with no double counting.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let ok = write(&dir, "ok.jpg", b"DUPE");
        let changed = write(&dir, "changed.jpg", b"DUPE");
        let gone = write(&dir, "gone.jpg", b"DUPE");
        let g = group(&keeper, &[&ok, &changed, &gone]);
        write(&dir, "changed.jpg", b"NOT THE SAME");
        fs::remove_file(&gone).unwrap();

        let out = apply(
            &guard(&dir),
            &[g],
            ActionMode::Trash,
            &MockRemover::new(),
            &mut |_| {},
        );

        assert_eq!(out.removed.len() + out.skipped.len(), 3);
        assert_eq!(out.removed, vec![ok]);
        assert_eq!(out.skipped.len(), 2);
    }

    #[test]
    fn delete_remover_removes_the_file_permanently() {
        // AC-7 / FR-11: the file is gone from the filesystem, not relocated.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"GONE");
        let victim = write(&dir, "victim.jpg", b"GONE");

        let out = apply(
            &guard(&dir),
            &[group(&keeper, &[&victim])],
            ActionMode::Delete,
            &deleter(dir.path()),
            &mut |_| {},
        );
        assert_eq!(out.removed, vec![victim.clone()]);

        assert!(!victim.exists(), "the file must be permanently gone");
        assert_eq!(
            ActionMode::Delete.past_tense(),
            "deleted",
            "the verb the report uses for this mechanism"
        );
    }

    #[test]
    fn the_delete_path_re_validates_exactly_like_the_trash_path() {
        // AC-7 + FR-16: the irreversible path gets the same TOCTOU defense, by
        // construction — it is the same executor with a different Remover.
        // A file changed since the scan must survive even under --delete.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let changed = write(&dir, "changed.jpg", b"DUPE");
        let ok = write(&dir, "ok.jpg", b"DUPE");
        let g = group(&keeper, &[&changed, &ok]);
        write(&dir, "changed.jpg", b"TAMPERED");

        let out = apply(
            &guard(&dir),
            &[g],
            ActionMode::Delete,
            &deleter(dir.path()),
            &mut |_| {},
        );

        assert_eq!(out.removed, vec![ok.clone()], "the valid duplicate goes");
        assert!(!ok.exists(), "and it is really gone");
        assert_eq!(out.skipped[0].reason, SkipReason::ContentChanged);
        assert!(
            changed.exists(),
            "a file changed since the scan must never be deleted"
        );
        assert!(keeper.exists(), "the keeper survives (NFR-1)");
    }

    #[cfg(unix)]
    #[test]
    fn skips_a_candidate_swapped_for_a_symlink() {
        // ADR-0008 calls this out by name: following a symlink planted between
        // scan and apply would trash something that was never scanned.
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup = write(&dir, "dup.jpg", b"DUPE");
        let g = group(&keeper, &[&dup]);

        fs::remove_file(&dup).unwrap();
        symlink(&keeper, &dup).expect("symlink creatable");

        let mock = MockRemover::new();
        let out = apply(&guard(&dir), &[g], ActionMode::Trash, &mock, &mut |_| {});

        assert_eq!(
            out.skipped[0].reason,
            SkipReason::IsASymlink,
            "the reason must say what is actually true: it is a symlink"
        );
        assert!(mock.calls().is_empty());
        assert!(keeper.exists(), "the symlink target must be untouched");
    }

    #[test]
    fn a_keeper_listed_as_removable_is_recorded_not_silently_dropped() {
        // The engine cannot produce this, so it means an invariant broke. It
        // must be visible in the output rather than skipped silently, and it
        // must not panic: aborting mid-loop would leave a half-applied tree
        // with no report at all.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup = write(&dir, "dup.jpg", b"DUPE");
        let mut g = group(&keeper, &[&dup]);
        g.removable.push(rec(&keeper));

        let mock = MockRemover::new();
        let out = apply(&guard(&dir), &[g], ActionMode::Trash, &mock, &mut |_| {});

        assert_eq!(out.removed, vec![dup], "the genuine duplicate still goes");
        assert_eq!(
            out.skipped.len(),
            1,
            "the violation is accounted for, not dropped"
        );
        assert_eq!(out.skipped[0].reason, SkipReason::KeeperInRemovableSet);
        assert!(keeper.exists(), "and the keeper is still never removed");
        assert!(
            !mock.calls().contains(&keeper),
            "the keeper is never offered to the remover"
        );
    }

    #[test]
    fn events_are_emitted_as_each_candidate_is_decided() {
        // The stream is what a killed run leaves behind, so it must carry every
        // decision — not just the ones that succeeded.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let ok = write(&dir, "ok.jpg", b"DUPE");
        let gone = write(&dir, "gone.jpg", b"DUPE");
        let g = group(&keeper, &[&gone, &ok]);
        fs::remove_file(&gone).unwrap();

        let mut seen: Vec<String> = Vec::new();
        let out = apply(
            &guard(&dir),
            &[g],
            ActionMode::Trash,
            &MockRemover::new(),
            &mut |event| match event {
                Event::Removed(p) => seen.push(format!("removed {}", p.display())),
                Event::Skipped(p, r) => seen.push(format!("skipped {} ({r})", p.display())),
            },
        );

        assert_eq!(seen.len(), 2, "one event per candidate; got {seen:?}");
        assert!(seen[0].starts_with("skipped"), "in iteration order");
        assert!(seen[1].starts_with("removed"));
        assert_eq!(out.removed.len() + out.skipped.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn skips_a_candidate_hard_linked_to_the_keeper_since_the_scan() {
        // FR-17 says hard-linked siblings are never removal candidates. The
        // engine enforces that at scan time; if the link appears afterwards,
        // the byte compare would happily pass, so identity is checked too.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup = write(&dir, "dup.jpg", b"DUPE");
        let g = group(&keeper, &[&dup]);

        fs::remove_file(&dup).unwrap();
        fs::hard_link(&keeper, &dup).expect("hard link creatable");

        let mock = MockRemover::new();
        let out = apply(&guard(&dir), &[g], ActionMode::Trash, &mock, &mut |_| {});

        assert_eq!(out.skipped[0].reason, SkipReason::SameFileAsKeeper);
        assert!(mock.calls().is_empty());
        assert!(dup.exists() && keeper.exists());
    }

    // ── Issue #163: a path that no longer resolves to where it was scanned ──

    #[cfg(unix)]
    fn swap_for_symlink(dir: &Path, target: &Path) {
        let old = dir.with_extension("old");
        fs::rename(dir, &old).unwrap();
        std::os::unix::fs::symlink(target, dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_candidate_whose_parent_directory_was_swapped_for_a_link() {
        // The scan saw `root/sub/secret.jpg`; by apply time `root/sub` is a
        // link to a directory outside the scan root holding a file of the same
        // name and content. Removing "root/sub/secret.jpg" would remove that
        // file instead — the byte check passes, because the keeper matches.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        for d in [&root, &root.join("sub"), &outside] {
            fs::write(
                d.join(if *d == root { "keep.jpg" } else { "secret.jpg" }),
                b"DUPE",
            )
            .unwrap();
        }
        let keeper = root.join("keep.jpg");
        let cand = root.join("sub").join("secret.jpg");
        let g = guard_for(&root, false);
        swap_for_symlink(&root.join("sub"), &outside);

        let out = apply(
            &g,
            &[group(&keeper, &[&cand])],
            ActionMode::Delete,
            &deleter(&root),
            &mut |_| {},
        );

        assert!(
            out.removed.is_empty(),
            "nothing may be removed; got {out:?}"
        );
        assert_eq!(out.skipped[0].reason, SkipReason::PathChanged);
        assert!(
            outside.join("secret.jpg").exists(),
            "the file outside the scan root survives"
        );
        assert!(root.join("sub.old").join("secret.jpg").exists());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_candidate_when_the_scan_root_itself_was_swapped_for_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        for d in [&root, &outside] {
            fs::write(d.join("keep.jpg"), b"DUPE").unwrap();
            fs::write(d.join("dup.jpg"), b"DUPE").unwrap();
        }
        let g = guard_for(&root, false);
        swap_for_symlink(&root, &outside);
        let mock = MockRemover::new();

        let out = apply(
            &g,
            &[group(&root.join("keep.jpg"), &[&root.join("dup.jpg")])],
            ActionMode::Trash,
            &mock,
            &mut |_| {},
        );

        assert_eq!(out.skipped[0].reason, SkipReason::PathChanged);
        assert!(mock.calls().is_empty());
        assert!(outside.join("dup.jpg").exists());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_candidate_whose_keeper_path_was_swapped_for_a_link() {
        // The candidate itself is in place, but the keeper it is about to be
        // compared with now resolves elsewhere: "the copy we keep" is no longer
        // the file the scan chose, so nothing is removed.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        fs::create_dir_all(root.join("k")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(root.join("k").join("keep.jpg"), b"DUPE").unwrap();
        fs::write(outside.join("keep.jpg"), b"DUPE").unwrap();
        fs::write(root.join("dup.jpg"), b"DUPE").unwrap();
        let g = guard_for(&root, false);
        swap_for_symlink(&root.join("k"), &outside);
        let mock = MockRemover::new();

        let out = apply(
            &g,
            &[group(
                &root.join("k").join("keep.jpg"),
                &[&root.join("dup.jpg")],
            )],
            ActionMode::Trash,
            &mock,
            &mut |_| {},
        );

        assert_eq!(out.skipped[0].reason, SkipReason::KeeperPathChanged);
        assert!(mock.calls().is_empty());
        assert!(root.join("dup.jpg").exists());
    }

    #[cfg(unix)]
    #[test]
    fn follow_symlinks_trusts_links_inside_the_tree_but_not_a_swapped_root() {
        // With --follow-symlinks a candidate reached through a link inside the
        // tree is legitimate (the user asked for it), so it is removed.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let real = dir.path().join("real");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&real).unwrap();
        fs::write(root.join("keep.jpg"), b"DUPE").unwrap();
        fs::write(real.join("dup.jpg"), b"DUPE").unwrap();
        std::os::unix::fs::symlink(&real, root.join("link")).unwrap();
        let keeper = root.join("keep.jpg");
        let cand = root.join("link").join("dup.jpg");

        let followed = apply(
            &guard_for(&root, true),
            &[group(&keeper, &[&cand])],
            ActionMode::Trash,
            &MockRemover::new(),
            &mut |_| {},
        );
        assert_eq!(followed.removed, vec![cand.clone()]);

        // Without the flag the same path is refused: a scan that does not
        // follow links never reaches a file through one, so it was swapped in.
        fs::write(real.join("dup.jpg"), b"DUPE").unwrap();
        let unfollowed = apply(
            &guard_for(&root, false),
            &[group(&keeper, &[&cand])],
            ActionMode::Trash,
            &MockRemover::new(),
            &mut |_| {},
        );
        assert_eq!(unfollowed.skipped[0].reason, SkipReason::PathChanged);

        // And --follow-symlinks still checks the root: swap it for a link to
        // a look-alike tree outside the scan, holding the same names.
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir_all(elsewhere.join("link")).unwrap();
        fs::write(elsewhere.join("keep.jpg"), b"DUPE").unwrap();
        fs::write(elsewhere.join("link").join("dup.jpg"), b"DUPE").unwrap();
        let g = guard_for(&root, true);
        swap_for_symlink(&root, &elsewhere);
        let swapped = apply(
            &g,
            &[group(&keeper, &[&cand])],
            ActionMode::Trash,
            &MockRemover::new(),
            &mut |_| {},
        );
        assert_eq!(swapped.skipped[0].reason, SkipReason::PathChanged);
    }

    #[test]
    fn a_path_under_no_scan_root_is_refused() {
        // Fail closed: apply is only ever handed paths from the scan, so a path
        // outside every root means the bookkeeping is wrong.
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup = write(&other, "dup.jpg", b"DUPE");
        let out = apply(
            &guard(&dir),
            &[group(&keeper, &[&dup])],
            ActionMode::Trash,
            &MockRemover::new(),
            &mut |_| {},
        );
        assert_eq!(out.skipped[0].reason, SkipReason::PathChanged);
        assert!(dup.exists());
    }

    #[test]
    fn expected_parent_handles_relative_and_file_roots() {
        let canon = Path::new("/real/photos");
        assert_eq!(
            expected_parent(Path::new("."), canon, Path::new("./a/b.jpg")),
            Some(PathBuf::from("/real/photos/a"))
        );
        assert_eq!(
            expected_parent(Path::new("photos"), canon, Path::new("photos/b.jpg")),
            Some(PathBuf::from("/real/photos"))
        );
        // A file given as the root: the candidate is the root itself.
        assert_eq!(
            expected_parent(
                Path::new("x.jpg"),
                Path::new("/real/x.jpg"),
                Path::new("x.jpg")
            ),
            Some(PathBuf::from("/real"))
        );
        assert_eq!(
            expected_parent(Path::new("a"), canon, Path::new("b/c.jpg")),
            None
        );
    }

    // The other side of #163: legitimate layouts must not be refused.

    #[test]
    fn nested_roots_pick_the_longest_and_still_remove() {
        // A hidden directory named as its own root next to its parent (which
        // `dedupe_roots` keeps): either root yields the same expectation.
        let dir = tempfile::tempdir().unwrap();
        let hidden = dir.path().join(".h");
        fs::create_dir_all(&hidden).unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup = hidden.join("dup.jpg");
        fs::write(&dup, b"DUPE").unwrap();
        let g = PathGuard::capture(&[dir.path().to_path_buf(), hidden.clone()], false);
        let out = apply(
            &g,
            &[group(&keeper, &[&dup])],
            ActionMode::Trash,
            &MockRemover::new(),
            &mut |_| {},
        );
        assert_eq!(out.removed, vec![dup], "skipped: {:?}", out.skipped);
    }

    #[cfg(unix)]
    #[test]
    fn a_root_given_through_a_symlink_still_removes() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir_all(real.join("sub")).unwrap();
        fs::write(real.join("keep.jpg"), b"DUPE").unwrap();
        fs::write(real.join("sub").join("dup.jpg"), b"DUPE").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let dup = link.join("sub").join("dup.jpg");
        let out = apply(
            &guard_for(&link, false),
            &[group(&link.join("keep.jpg"), &[&dup])],
            ActionMode::Trash,
            &MockRemover::new(),
            &mut |_| {},
        );
        assert_eq!(out.removed, vec![dup], "skipped: {:?}", out.skipped);
    }

    #[test]
    fn a_directory_replaced_by_another_real_directory_is_not_refused() {
        // The invariant is "the path still leads to the same place", not "the
        // directory is the same object": a real directory put in place of
        // another is inside the tree, so what it holds is fair game.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let sub = dir.path().join("sub");
        fs::create_dir_all(&sub).unwrap();
        let g = guard(&dir);
        fs::rename(&sub, dir.path().join("sub.old")).unwrap();
        fs::create_dir_all(&sub).unwrap();
        let dup = sub.join("dup.jpg");
        fs::write(&dup, b"DUPE").unwrap();
        let out = apply(
            &g,
            &[group(&keeper, &[&dup])],
            ActionMode::Trash,
            &MockRemover::new(),
            &mut |_| {},
        );
        assert_eq!(out.removed, vec![dup], "skipped: {:?}", out.skipped);
    }

    #[test]
    fn a_root_that_could_not_be_resolved_is_unverifiable_not_changed() {
        // Fail closed, but say why truthfully: nothing is known to have moved.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("later");
        let g = guard_for(&root, false); // does not exist yet
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("keep.jpg"), b"DUPE").unwrap();
        fs::write(root.join("dup.jpg"), b"DUPE").unwrap();
        let out = apply(
            &g,
            &[group(&root.join("keep.jpg"), &[&root.join("dup.jpg")])],
            ActionMode::Trash,
            &MockRemover::new(),
            &mut |_| {},
        );
        assert!(
            matches!(&out.skipped[0].reason, SkipReason::Unverifiable(e) if e.contains("could not resolve")),
            "got {:?}",
            out.skipped
        );
        assert!(root.join("dup.jpg").exists());
    }

    #[test]
    fn a_removed_parent_directory_is_reported_as_vanished() {
        // A whole directory removed since the scan is the routine "already
        // gone" case, not an unverifiable one.
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let sub = dir.path().join("sub");
        fs::create_dir_all(&sub).unwrap();
        let dup = sub.join("dup.jpg");
        fs::write(&dup, b"DUPE").unwrap();
        let g = guard(&dir);
        fs::remove_dir_all(&sub).unwrap();
        let out = apply(
            &g,
            &[group(&keeper, &[&dup])],
            ActionMode::Trash,
            &MockRemover::new(),
            &mut |_| {},
        );
        assert_eq!(out.skipped[0].reason, SkipReason::Vanished);
    }

    // ── Issue #174: a FIFO must never hang the apply ─────────────────────────

    #[test]
    fn candidate_open_errors_map_to_their_reasons() {
        assert_eq!(
            candidate_open_error(io::Error::from(io::ErrorKind::NotFound)),
            SkipReason::Vanished
        );
        let dir = tempfile::tempdir().unwrap();
        let not_regular = open_regular(dir.path()).unwrap_err();
        if cfg!(unix) {
            assert_eq!(
                candidate_open_error(not_regular),
                SkipReason::NotARegularFile
            );
        }
        assert!(matches!(
            candidate_open_error(io::Error::other("boom")),
            SkipReason::Unverifiable(e) if e == "boom"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_candidate_is_skipped_promptly() {
        use std::sync::mpsc;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup = write(&dir, "dup.jpg", b"DUPE");
        let g = group(&keeper, &[&dup]);
        let guard = guard(&dir);
        fs::remove_file(&dup).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&dup)
                .status()
                .unwrap()
                .success()
        );

        // In a thread with a timeout: a regression must fail, not hang.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let out = apply(
                &guard,
                &[g],
                ActionMode::Trash,
                &MockRemover::new(),
                &mut |_| {},
            );
            let _ = tx.send(out);
        });
        let out = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("apply must not block on a FIFO");
        assert_eq!(out.skipped[0].reason, SkipReason::NotARegularFile);
        assert!(out.removed.is_empty());
    }

    /// The `--delete` remover `main.rs` builds, for a scan rooted at `root`.
    fn deleter(root: &Path) -> DeleteRemover {
        DeleteRemover::new(RootHandles::capture(&[root.to_path_buf()], false))
    }

    // ── ADR-0024 / issue #171: --delete removes through handles ─────────────

    #[cfg(unix)]
    #[test]
    fn delete_removes_the_verified_file_even_if_its_directory_is_swapped_at_the_last_moment() {
        // The race check 5 cannot close: the directory is swapped for a link
        // to outside the tree *after* every check passed. Removal by path
        // would now hit outside/secret.jpg; through the held handle it removes
        // the file that was verified.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(root.join("keep.jpg"), b"DUPE").unwrap();
        fs::write(root.join("sub/secret.jpg"), b"DUPE").unwrap();
        fs::write(outside.join("secret.jpg"), b"DUPE").unwrap();
        let cand = root.join("sub/secret.jpg");
        let g = guard_for(&root, false);
        let del = deleter(&root);
        let (sub, outside2) = (root.join("sub"), outside.clone());

        let out = apply_inner(
            &g,
            &[group(&root.join("keep.jpg"), &[&cand])],
            ActionMode::Delete,
            &del,
            &mut |_| {},
            &mut |_| swap_for_symlink(&sub, &outside2),
        );

        assert_eq!(out.removed, vec![cand], "skipped: {:?}", out.skipped);
        assert!(
            outside.join("secret.jpg").exists(),
            "the outside file survives"
        );
        assert!(
            !root.join("sub.old/secret.jpg").exists(),
            "the verified file is the one removed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn delete_refuses_a_name_that_was_replaced_after_verification() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let cand = write(&dir, "dup.jpg", b"DUPE");
        let sibling = write(&dir, "sibling.jpg", b"DUPE");
        let del = deleter(dir.path());
        let (from, to) = (sibling.clone(), cand.clone());
        let out = apply_inner(
            &guard(&dir),
            &[group(&keeper, &[&cand])],
            ActionMode::Delete,
            &del,
            &mut |_| {},
            &mut |_| fs::rename(&from, &to).unwrap(),
        );
        assert!(out.removed.is_empty());
        assert_eq!(out.skipped[0].reason, SkipReason::ReplacedAfterVerification);
        assert!(cand.exists(), "the file now at that name is left alone");
    }

    #[cfg(unix)]
    #[test]
    fn delete_never_removes_a_link_swapped_in_after_verification_nor_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let cand = write(&dir, "dup.jpg", b"DUPE");
        let target = write(&dir, "precious.jpg", b"DUPE");
        let del = deleter(dir.path());
        let (link, tgt) = (cand.clone(), target.clone());
        let out = apply_inner(
            &guard(&dir),
            &[group(&keeper, &[&cand])],
            ActionMode::Delete,
            &del,
            &mut |_| {},
            &mut |_| {
                fs::remove_file(&link).unwrap();
                std::os::unix::fs::symlink(&tgt, &link).unwrap();
            },
        );
        assert_eq!(out.skipped[0].reason, SkipReason::ReplacedAfterVerification);
        assert!(target.exists());
        assert!(fs::symlink_metadata(&cand).unwrap().is_symlink());
    }

    #[test]
    fn delete_keeps_todays_skip_reasons_when_a_file_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup = write(&dir, "dup.jpg", b"DUPE");
        let g1 = group(&keeper, &[&dup]);
        fs::remove_file(&dup).unwrap();
        let k2 = write(&dir, "k2.jpg", b"DUPE");
        let d2 = write(&dir, "d2.jpg", b"DUPE");
        let g2 = group(&k2, &[&d2]);
        fs::remove_file(&k2).unwrap();
        let out = apply(
            &guard(&dir),
            &[g1, g2],
            ActionMode::Delete,
            &deleter(dir.path()),
            &mut |_| {},
        );
        assert_eq!(out.skipped[0].reason, SkipReason::Vanished);
        assert_eq!(out.skipped[1].reason, SkipReason::KeeperUnusable);
        assert!(d2.exists());
    }

    #[cfg(unix)]
    #[test]
    fn delete_refuses_a_link_in_either_role() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let real = write(&dir, "real.jpg", b"DUPE");
        let cand_link = dir.path().join("cand-link.jpg");
        std::os::unix::fs::symlink(&real, &cand_link).unwrap();
        let keeper_link = dir.path().join("keeper-link.jpg");
        std::os::unix::fs::symlink(&keeper, &keeper_link).unwrap();
        let dup = write(&dir, "dup.jpg", b"DUPE");
        let out = apply(
            &guard(&dir),
            &[group(&keeper, &[&cand_link]), group(&keeper_link, &[&dup])],
            ActionMode::Delete,
            &deleter(dir.path()),
            &mut |_| {},
        );
        assert_eq!(out.skipped[0].reason, SkipReason::IsASymlink);
        assert_eq!(out.skipped[1].reason, SkipReason::KeeperIsASymlink);
        assert!(real.exists() && dup.exists());
    }

    #[test]
    fn handle_path_errors_map_to_todays_reasons_per_role() {
        use crate::pinned::{RemoveError, WalkError};
        let io = || io::Error::other("x");
        let c = |e| walk_skip(Role::Candidate, e);
        let k = |e| walk_skip(Role::Keeper, e);
        assert_eq!(c(WalkError::Missing), SkipReason::Vanished);
        assert_eq!(c(WalkError::Displaced), SkipReason::PathChanged);
        assert_eq!(c(WalkError::FinalIsLink), SkipReason::IsASymlink);
        assert_eq!(c(WalkError::NotRegular), SkipReason::NotARegularFile);
        assert!(
            matches!(c(WalkError::InUse(io())), SkipReason::RemovalFailed(m) if m.contains("in use"))
        );
        assert!(matches!(
            c(WalkError::Io(io())),
            SkipReason::Unverifiable(_)
        ));
        assert_eq!(k(WalkError::Missing), SkipReason::KeeperUnusable);
        assert_eq!(k(WalkError::Displaced), SkipReason::KeeperPathChanged);
        assert_eq!(k(WalkError::FinalIsLink), SkipReason::KeeperIsASymlink);
        assert_eq!(k(WalkError::NotRegular), SkipReason::KeeperUnusable);
        assert_eq!(k(WalkError::InUse(io())), SkipReason::KeeperUnusable);
        assert_eq!(k(WalkError::Io(io())), SkipReason::KeeperUnusable);
        assert_eq!(remove_skip(RemoveError::Missing), SkipReason::Vanished);
        assert_eq!(
            remove_skip(RemoveError::Replaced),
            SkipReason::ReplacedAfterVerification
        );
        assert!(matches!(
            remove_skip(RemoveError::Io(io())),
            SkipReason::RemovalFailed(_)
        ));
    }

    #[test]
    fn delete_reports_a_hard_linked_candidate_as_the_keeper_itself() {
        // Cross-platform: on Windows this pins the keeper's share mode, which
        // must let the candidate's DELETE open through so the pair is
        // recognised as one file (ADR-0024, step 3).
        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup = write(&dir, "dup.jpg", b"DUPE");
        let g = group(&keeper, &[&dup]);
        fs::remove_file(&dup).unwrap();
        fs::hard_link(&keeper, &dup).unwrap();
        let out = apply(
            &guard(&dir),
            &[g],
            ActionMode::Delete,
            &deleter(dir.path()),
            &mut |_| {},
        );
        assert_eq!(out.skipped[0].reason, SkipReason::SameFileAsKeeper);
        assert!(keeper.exists() && dup.exists());
    }

    #[test]
    fn delete_remover_never_removes_by_path() {
        let dir = tempfile::tempdir().unwrap();
        let f = write(&dir, "x.jpg", b"x");
        assert!(deleter(dir.path()).remove(&f).is_err());
        assert!(f.exists());
    }

    fn guard_for(root: &Path, follow_symlinks: bool) -> PathGuard {
        PathGuard::capture(&[root.to_path_buf()], follow_symlinks)
    }

    // ── ADR-0017 / TASK-0338: `apply` span ────────────────────────────────

    #[test]
    fn apply_emits_an_apply_span_with_expected_fields() {
        use crate::trace_test_support::capture;

        let dir = tempfile::tempdir().unwrap();
        let keeper = write(&dir, "keep.jpg", b"DUPE");
        let dup1 = write(&dir, "dup1.jpg", b"DUPE");
        let dup2 = write(&dir, "dup2.jpg", b"DUPE");

        let mock = MockRemover::new();
        let out = capture(|| {
            let _ = apply(
                &guard(&dir),
                &[group(&keeper, &[&dup1, &dup2])],
                ActionMode::Trash,
                &mock,
                &mut |_| {},
            );
        });

        assert!(
            out.contains("apply"),
            "expected an `apply` span; got:\n{out}"
        );
        assert!(out.contains("mode=\"trash\""), "got:\n{out}");
        assert!(out.contains("groups=1"), "got:\n{out}");
        assert!(out.contains("removed=2"), "got:\n{out}");
        assert!(out.contains("skipped=0"), "got:\n{out}");
    }
}
