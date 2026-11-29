//! Opening a scanned file for reading, safely (issue #174).
//!
//! Every file imgdedup reads was a regular file when it was enumerated, but
//! the tree can change before it is opened. If someone swaps a FIFO (named
//! pipe) in, a plain `File::open` blocks until a writer appears — forever, in
//! practice — and the run hangs. So scanned files are opened with
//! [`open_regular`]: non-blocking and without acquiring a controlling
//! terminal, then checked through the open handle to be a regular file before
//! a single byte is read. A FIFO or terminal returns at once instead of
//! blocking; a device node swapped in still sees the open (its driver's open
//! and close run), but is never read from. `O_NONBLOCK` has no effect on
//! reads from a regular file.

use std::error::Error;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

/// The error payload [`open_regular`] uses when the path opened is not a
/// regular file. Detect it with [`is_not_regular`].
#[derive(Debug)]
struct NotRegularFile;

impl fmt::Display for NotRegularFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not a regular file")
    }
}

impl Error for NotRegularFile {}

/// Open `path` for reading, refusing anything that is not a regular file.
///
/// On Unix the open is `O_NONBLOCK | O_NOCTTY`, so a FIFO or a terminal device
/// swapped in for the file returns at once instead of blocking. The type check
/// is made on the open handle, not the path, so it is about the file that will
/// be read.
pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, NotRegularFile));
    }
    Ok(file)
}

/// Whether `e` is [`open_regular`]'s "not a regular file" refusal.
pub(crate) fn is_not_regular(e: &io::Error) -> bool {
    e.get_ref()
        .is_some_and(|inner| inner.is::<NotRegularFile>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn opens_and_reads_a_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jpg");
        std::fs::write(&p, b"DATA").unwrap();
        let mut s = String::new();
        open_regular(&p).unwrap().read_to_string(&mut s).unwrap();
        assert_eq!(s, "DATA");
    }

    #[test]
    fn refuses_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let e = open_regular(dir.path()).expect_err("a directory is not a regular file");
        // On Windows opening a directory for reading fails before the check;
        // either way it is refused.
        if cfg!(unix) {
            assert!(is_not_regular(&e), "got {e:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_fifo_without_blocking() {
        use std::sync::mpsc;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("swapped.jpg");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(status.success());

        // In a thread with a timeout, so a regression fails instead of
        // hanging the test run: a plain File::open blocks here forever.
        let (tx, rx) = mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let _ = tx.send(open_regular(&path).map(|_| ()));
        });
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("opening a FIFO must not block");
        let e = result.expect_err("a FIFO is not a regular file");
        assert!(is_not_regular(&e), "got {e:?}");
    }

    #[test]
    fn other_errors_are_not_mistaken_for_not_regular() {
        let dir = tempfile::tempdir().unwrap();
        let e = open_regular(&dir.path().join("missing.jpg")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        assert!(!is_not_regular(&e));
    }
}
