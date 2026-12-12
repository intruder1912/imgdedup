//! Handle-based removal for `--delete` (ADR-0024, issue #171).
//!
//! `--delete` used to name the file it removed by path, so between the last
//! re-validation check and the removal a directory on that path could be
//! re-pointed (ADR-0008, "a fifth check"). Here every scan root is opened once,
//! before enumeration, and a removal walks from that handle down to the file's
//! parent directory one plain name at a time, without following links. The
//! file is then opened relative to that parent, verified through the open
//! handle, and removed relative to the same parent: by `unlinkat` after an
//! identity check on Unix, by its own handle on Windows.
//!
//! Trash mode does not use this module: the OS trash only takes a path.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as sys;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as sys;

/// An open directory handle.
pub(crate) type Dir = sys::Dir;

/// Which file of a removal a handle is for. The candidate is opened so it can
/// be deleted; the keeper only so it can be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Candidate,
    Keeper,
}

/// Why a path could not be pinned. Mapped to skip reasons per [`Role`] by the
/// apply stage (ADR-0024, "Skip reasons").
#[derive(Debug)]
pub(crate) enum WalkError {
    /// An entry on the path does not exist (any more).
    Missing,
    /// A directory on the path is a link (or junction) or not a directory, or
    /// the path is not under any scan root.
    Displaced,
    /// The final component is a link.
    FinalIsLink,
    /// The final component is not a regular file (a directory, a FIFO, ...).
    NotRegular,
    /// Windows: another program holds the file in a way that forbids this
    /// open (a sharing violation).
    #[cfg_attr(not(windows), allow(dead_code))]
    InUse(io::Error),
    /// Anything else, including a scan root that could not be opened.
    Io(io::Error),
}

/// Why a pinned file could not be removed.
#[derive(Debug)]
pub(crate) enum RemoveError {
    /// Unix: the name is gone by the time of removal.
    #[cfg_attr(windows, allow(dead_code))]
    Missing,
    /// Unix: the name no longer refers to the file that was verified.
    #[cfg_attr(windows, allow(dead_code))]
    Replaced,
    Io(io::Error),
}

struct Root {
    /// The scan root as the user gave it.
    given: PathBuf,
    /// Its directory handle, or the parent's for a file root; shared between
    /// roots with the same directory.
    dir: Result<Arc<Dir>, String>,
    /// For a root that is a file: its name inside `dir`.
    file_name: Option<OsString>,
}

/// The scan roots' directory handles, opened before enumeration (ADR-0024,
/// "The removal walk", step 1). Built only for `--apply --delete`.
pub(crate) struct RootHandles {
    roots: Vec<Root>,
    follow_symlinks: bool,
}

impl RootHandles {
    /// Open a handle for every scan root, following the root itself if the
    /// user named a link. Directory handles are shared by as-given path, so a
    /// shell glob of many files in one directory holds one handle. A root that
    /// cannot be opened is remembered as such: removals under it fail closed.
    pub(crate) fn capture(roots: &[PathBuf], follow_symlinks: bool) -> Self {
        let mut opened: HashMap<PathBuf, Result<Arc<Dir>, String>> = HashMap::new();
        let mut open_dir = |p: &Path| -> Result<Arc<Dir>, String> {
            opened
                .entry(p.to_path_buf())
                .or_insert_with(|| {
                    sys::open_root_dir(p)
                        .map(Arc::new)
                        .map_err(|e| format!("could not open {}: {e}", p.display()))
                })
                .clone()
        };
        let roots = roots
            .iter()
            .map(|given| match std::fs::metadata(given) {
                Ok(m) if m.is_dir() => Root {
                    given: given.clone(),
                    dir: open_dir(given),
                    file_name: None,
                },
                Ok(_) => match given.file_name() {
                    Some(name) => Root {
                        given: given.clone(),
                        dir: open_dir(parent_or_dot(given)),
                        file_name: Some(name.to_owned()),
                    },
                    None => Root {
                        given: given.clone(),
                        dir: Err(format!("{} has no file name", given.display())),
                        file_name: None,
                    },
                },
                Err(e) => Root {
                    given: given.clone(),
                    dir: Err(format!("could not open {}: {e}", given.display())),
                    file_name: None,
                },
            })
            .collect();
        Self {
            roots,
            follow_symlinks,
        }
    }

    /// The root handle and the plain names leading from it to `path`: the
    /// directories to walk, then the file's own name.
    fn locate<'p>(&self, path: &'p Path) -> Result<(&Dir, Vec<&'p OsStr>, OsString), WalkError> {
        let root = self
            .roots
            .iter()
            .filter(|r| path.starts_with(&r.given))
            .max_by_key(|r| r.given.components().count())
            .ok_or(WalkError::Displaced)?;
        let dir = root
            .dir
            .as_ref()
            .map_err(|e| WalkError::Io(io::Error::other(e.clone())))?;
        let rest = path
            .strip_prefix(&root.given)
            .map_err(|_| WalkError::Displaced)?;
        let mut names = Vec::new();
        for component in rest.components() {
            match component {
                Component::Normal(name) => names.push(name),
                _ => return Err(WalkError::Displaced),
            }
        }
        if let Some(file_name) = &root.file_name {
            return if names.is_empty() {
                Ok((dir, names, file_name.clone()))
            } else {
                Err(WalkError::Displaced)
            };
        }
        let name = names.pop().ok_or(WalkError::Displaced)?.to_owned();
        Ok((dir, names, name))
    }

    /// How many distinct directory handles are held (issue #176).
    pub(crate) fn distinct_dirs(&self) -> usize {
        let mut seen: Vec<*const Dir> = Vec::new();
        for root in &self.roots {
            if let Ok(dir) = &root.dir {
                let p = Arc::as_ptr(dir);
                if !seen.contains(&p) {
                    seen.push(p);
                }
            }
        }
        seen.len()
    }
}

/// Raise the soft open-file limit as far as the system allows (Unix), so the
/// root handles `--apply --delete` holds for the whole run cannot starve the
/// scan of file descriptors (issue #176). Returns the resulting soft limit, or
/// `None` where there is no such limit (Windows) or it is unlimited.
pub(crate) fn raise_open_file_limit() -> Option<u64> {
    sys::raise_open_file_limit()
}

/// The current soft open-file limit (Unix), or `None` where there is no such
/// limit (Windows) or it is unlimited. The scan walk sizes its descriptor cap
/// from it (issue #193, ADR-0025).
pub(crate) fn open_file_limit() -> Option<u64> {
    sys::open_file_limit()
}

/// Refuse a `--apply --delete` run that would hold more directory handles
/// than half the open-file limit: the other half is left to the scan itself.
/// The fix for the user is to name the folders instead of thousands of files
/// spread across them.
pub(crate) fn check_handle_budget(distinct_dirs: usize, limit: Option<u64>) -> Result<(), String> {
    let Some(limit) = limit else {
        return Ok(());
    };
    let budget = limit / 2;
    if distinct_dirs as u64 > budget {
        return Err(format!(
            "--apply --delete would keep {distinct_dirs} folders open for the whole run, \
             more than imgdedup can hold here (at most {budget}: half the open-file limit \
             of {limit}); pass the folders themselves instead of the files in them"
        ));
    }
    Ok(())
}

fn parent_or_dot(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

/// A file opened through the walk, with the directory handle it was found in.
#[derive(Debug)]
pub(crate) struct Pinned {
    parent: Dir,
    name: OsString,
    file: File,
}

impl Pinned {
    pub(crate) fn file_mut(&mut self) -> &mut File {
        &mut self.file
    }

    /// Remove the file this handle was opened on. See ADR-0024, step 5.
    pub(crate) fn remove(self) -> Result<(), RemoveError> {
        sys::remove(&self.parent, &self.name, self.file)
    }
}

/// Walk from the scan root's handle to `path` and open it for `role`.
pub(crate) fn pin(roots: &RootHandles, path: &Path, role: Role) -> Result<Pinned, WalkError> {
    let (root, dirs, name) = roots.locate(path)?;
    let parent = sys::walk(root, &dirs, roots.follow_symlinks)?;
    let file = sys::open_file(&parent, &name, role)?;
    Ok(Pinned { parent, name, file })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Read;

    fn read(p: &mut Pinned) -> String {
        let mut s = String::new();
        p.file_mut().read_to_string(&mut s).unwrap();
        s
    }

    #[test]
    fn pins_and_removes_a_file_below_a_directory_root() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        let f = dir.path().join("a/b/x.jpg");
        fs::write(&f, b"DATA").unwrap();
        let roots = RootHandles::capture(&[dir.path().to_path_buf()], false);
        let mut p = pin(&roots, &f, Role::Candidate).unwrap();
        assert_eq!(read(&mut p), "DATA");
        p.remove().unwrap();
        assert!(!f.exists());
    }

    #[test]
    fn a_file_root_is_pinned_through_its_parent() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("x.jpg");
        fs::write(&f, b"DATA").unwrap();
        let roots = RootHandles::capture(std::slice::from_ref(&f), false);
        pin(&roots, &f, Role::Candidate).unwrap().remove().unwrap();
        assert!(!f.exists());
    }

    #[test]
    fn many_file_roots_in_one_directory_share_one_handle() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<PathBuf> = (0..500)
            .map(|i| {
                let p = dir.path().join(format!("{i}.jpg"));
                fs::write(&p, b"x").unwrap();
                p
            })
            .collect();
        assert_eq!(RootHandles::capture(&files, false).distinct_dirs(), 1);
    }

    #[test]
    fn the_handle_budget_is_half_the_open_file_limit() {
        assert!(check_handle_budget(10, None).is_ok(), "no limit, no budget");
        assert!(check_handle_budget(128, Some(256)).is_ok());
        let e = check_handle_budget(129, Some(256)).unwrap_err();
        assert!(
            e.contains("129 folders") && e.contains("pass the folders themselves"),
            "{e}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn raising_the_open_file_limit_never_lowers_it() {
        let before = rustix::process::getrlimit(rustix::process::Resource::Nofile).current;
        let after = raise_open_file_limit();
        match (before, after) {
            (Some(b), Some(a)) => assert!(a >= b, "{a} < {b}"),
            // Raised to unlimited (possible on some BSDs), or already so.
            (_, None) => {}
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn missing_entries_and_unknown_paths_are_reported_as_such() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let roots = RootHandles::capture(&[dir.path().to_path_buf()], false);
        assert!(matches!(
            pin(&roots, &dir.path().join("gone/x.jpg"), Role::Candidate),
            Err(WalkError::Missing)
        ));
        assert!(matches!(
            pin(&roots, &dir.path().join("x.jpg"), Role::Candidate),
            Err(WalkError::Missing)
        ));
        assert!(matches!(
            pin(&roots, &other.path().join("x.jpg"), Role::Candidate),
            Err(WalkError::Displaced)
        ));
    }

    #[test]
    fn a_directory_in_the_final_position_is_not_regular() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("d.jpg")).unwrap();
        let roots = RootHandles::capture(&[dir.path().to_path_buf()], false);
        assert!(matches!(
            pin(&roots, &dir.path().join("d.jpg"), Role::Candidate),
            Err(WalkError::NotRegular)
        ));
    }

    #[test]
    fn a_root_renamed_after_capture_is_still_reached_through_its_handle() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("x.jpg"), b"ORIGINAL").unwrap();
        let roots = RootHandles::capture(std::slice::from_ref(&root), false);
        fs::rename(&root, dir.path().join("moved")).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("x.jpg"), b"IMPOSTOR").unwrap();
        let mut p = pin(&roots, &root.join("x.jpg"), Role::Candidate).unwrap();
        assert_eq!(read(&mut p), "ORIGINAL");
        p.remove().unwrap();
        assert!(!dir.path().join("moved/x.jpg").exists());
        assert!(root.join("x.jpg").exists(), "the look-alike is untouched");
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_directory_on_the_way_is_displaced_unless_links_are_followed() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("x.jpg"), b"x").unwrap();
        let root = dir.path().join("root");
        fs::create_dir(&root).unwrap();
        std::os::unix::fs::symlink(&real, root.join("link")).unwrap();
        let path = root.join("link/x.jpg");
        let strict = RootHandles::capture(std::slice::from_ref(&root), false);
        assert!(matches!(
            pin(&strict, &path, Role::Candidate),
            Err(WalkError::Displaced)
        ));
        let follow = RootHandles::capture(std::slice::from_ref(&root), true);
        assert!(pin(&follow, &path, Role::Candidate).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_final_link_is_never_followed() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("target.jpg"), b"x").unwrap();
        std::os::unix::fs::symlink(dir.path().join("target.jpg"), dir.path().join("l.jpg"))
            .unwrap();
        for follow in [false, true] {
            let roots = RootHandles::capture(&[dir.path().to_path_buf()], follow);
            assert!(matches!(
                pin(&roots, &dir.path().join("l.jpg"), Role::Candidate),
                Err(WalkError::FinalIsLink)
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_name_replaced_after_pinning_is_not_removed() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("x.jpg");
        fs::write(&f, b"VERIFIED").unwrap();
        fs::write(dir.path().join("other.jpg"), b"OTHER").unwrap();
        let roots = RootHandles::capture(&[dir.path().to_path_buf()], false);
        let p = pin(&roots, &f, Role::Candidate).unwrap();
        fs::rename(dir.path().join("other.jpg"), &f).unwrap();
        assert!(matches!(p.remove(), Err(RemoveError::Replaced)));
        assert_eq!(fs::read(&f).unwrap(), b"OTHER");
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_blocking() {
        use std::sync::mpsc;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("x.jpg");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&f)
                .status()
                .unwrap()
                .success()
        );
        let roots = RootHandles::capture(&[dir.path().to_path_buf()], false);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(matches!(
                pin(&roots, &f, Role::Candidate),
                Err(WalkError::NotRegular)
            ));
        });
        assert!(
            rx.recv_timeout(Duration::from_secs(5))
                .expect("must not block")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_execute_only_directory_on_the_way_still_works() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let x = dir.path().join("x");
        fs::create_dir(&x).unwrap();
        fs::write(x.join("f.jpg"), b"x").unwrap();
        let roots = RootHandles::capture(&[dir.path().to_path_buf()], false);
        fs::set_permissions(&x, fs::Permissions::from_mode(0o300)).unwrap();
        let result = pin(&roots, &x.join("f.jpg"), Role::Candidate).map(Pinned::remove);
        fs::set_permissions(&x, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(result, Ok(Ok(()))), "got {result:?}");
    }
}
