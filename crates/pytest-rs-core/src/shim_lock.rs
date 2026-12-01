//! Removing what other builds left in the per-user directory (`user_dir`).
//!
//! Every build extracts its shims to its own `shims-<version>-<hash>`
//! (`python::shim_root`), so each rebuild or upgrade leaves the previous
//! directory behind. A directory can only be removed once no process still
//! imports from it, and a run of an older build may be going on in another
//! terminal. So every run holds a shared `flock` on `<shim dir>.lock` for its
//! whole lifetime, and a directory is removed only by a process that gets the
//! exclusive lock on its lock file without waiting.
//!
//! Only a run that has just extracted its own shims (the first run of a new
//! build) looks for stale directories: warm runs pay for the shared lock and
//! nothing else. A directory used within the last [`MIN_IDLE`] is also kept,
//! so two installed versions run alternately (two projects pinned to
//! different releases) don't delete each other's shims on every run.
//!
//! `PYTEST_RS_EXE` launchers (`runner_exe`) are removed in the same pass when
//! the interpreter they start no longer exists (nothing can use them then)
//! and they too went unused for [`MIN_IDLE`] (the interpreter may be missing
//! only while its venv is recreated).
//!
//! Directories older builds (0.0.17 and before) extracted to
//! `<temp dir>/pytest-rs-<version>-<hash>` are not touched: those builds
//! don't take the lock, and the OS cleans its temp dir.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

/// Prefix of a shim directory's name in the per-user directory.
pub(crate) const SHIM_DIR_PREFIX: &str = "shims-";

/// How long a shim directory must have gone unused before another build
/// removes it.
const MIN_IDLE: Duration = Duration::from_secs(60 * 60);

/// The shared lock this process holds on its own shim directory, kept open
/// until the process exits. A forked xdist worker inherits it (the lock
/// belongs to the open file description); a spawned one takes its own.
static HELD: OnceLock<File> = OnceLock::new();

/// `<dir>.lock`, next to `dir` rather than inside it, so removing the
/// directory never removes a lock someone is waiting on.
fn lock_path(dir: &Path) -> PathBuf {
    let mut name = dir.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

/// flock(2), retried when a signal interrupts a blocking wait (EINTR).
fn flock(file: &File, operation: libc::c_int) -> std::io::Result<()> {
    loop {
        #[allow(unsafe_code)]
        // SAFETY: flock(2) on a descriptor `file` keeps open for the call.
        let rc = unsafe { libc::flock(file.as_raw_fd(), operation) };
        if rc == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

fn open_lock(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
}

/// Whether `file` is still the file at `path`: a process removing a stale
/// directory unlinks the lock file while holding it, so a waiter that gets
/// the lock afterwards holds a lock on a file nobody else will open.
fn is_current(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (file.metadata(), std::fs::metadata(path)) {
        (Ok(held), Ok(current)) => held.dev() == current.dev() && held.ino() == current.ino(),
        _ => false,
    }
}

/// Take the shared lock on `dir` (waiting while another process removes it)
/// and mark it used now. The returned file holds the lock until dropped.
pub(crate) fn lock_shared(dir: &Path) -> std::io::Result<File> {
    let path = lock_path(dir);
    loop {
        let file = open_lock(&path)?;
        flock(&file, libc::LOCK_SH)?;
        if is_current(&file, &path) {
            // The lock file's mtime records the last use; failing to set
            // it only makes the directory look idle sooner.
            let _ = file.set_modified(SystemTime::now());
            return Ok(file);
        }
    }
}

/// Hold the shared lock on this process's shim directory `dir` for the rest
/// of the process. Idempotent: in-process nested runs reuse the first lock.
pub(crate) fn hold(dir: &Path) -> std::io::Result<()> {
    if HELD.get().is_none() {
        let file = lock_shared(dir)?;
        let _ = HELD.set(file);
    }
    Ok(())
}

/// Remove `dir` if no process holds its lock and it has been idle for
/// `min_idle`; returns whether it was removed.
pub(crate) fn remove_if_unused(dir: &Path, min_idle: Duration, now: SystemTime) -> bool {
    let path = lock_path(dir);
    // A directory without a lock file was left by a build from before the
    // lock existed; creating one here lets this function treat it alike, with
    // the directory's own mtime (its last extraction) as its last use.
    let had_lock = path.exists();
    if !had_lock && !dir.exists() {
        // Both gone, e.g. a lock file listed by the same read_dir pass that
        // removed it with its directory: don't create one again.
        return false;
    }
    let Ok(file) = open_lock(&path) else {
        return false;
    };
    if flock(&file, libc::LOCK_EX | libc::LOCK_NB).is_err() || !is_current(&file, &path) {
        return false;
    }
    let last_used = if had_lock {
        file.metadata()
    } else {
        std::fs::metadata(dir)
    }
    .and_then(|meta| meta.modified())
    .ok();
    let idle =
        last_used.is_some_and(|last| now.duration_since(last).unwrap_or_default() >= min_idle);
    if !idle {
        return false;
    }
    // Directory first, lock file last: a process waiting for the shared lock
    // gets it only after both are gone, sees the lock file was replaced, and
    // starts over (re-extracting its shims).
    let removed = match std::fs::remove_dir_all(dir) {
        Ok(()) => true,
        Err(err) => err.kind() == std::io::ErrorKind::NotFound,
    };
    if removed {
        let _ = std::fs::remove_file(&path);
    }
    removed
}

/// Remove the other builds' unused shim directories, their lock files, and
/// launchers for interpreters that are gone, from the per-user directory
/// `user_dir`, sparing `own` (this process's shim directory). Best effort:
/// any error just leaves the entry for a later run.
pub(crate) fn remove_stale(user_dir: &Path, own: &Path, min_idle: Duration, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(user_dir) else {
        return;
    };
    let own_lock = lock_path(own);
    entries.flatten().for_each(|entry| {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(kind) = entry.file_type() else {
            return;
        };
        if path == own || path == own_lock {
            return;
        }
        if kind.is_dir() && name.starts_with(SHIM_DIR_PREFIX) {
            remove_if_unused(&path, min_idle, now);
        } else if kind.is_file() && name.starts_with(SHIM_DIR_PREFIX) && name.ends_with(".lock") {
            // A lock file whose directory is gone (removed, or never
            // extracted): remove it under the same lock.
            let dir = path.with_extension("");
            if !dir.exists() {
                remove_if_unused(&dir, min_idle, now);
            }
        } else if kind.is_file()
            && crate::runner_exe::is_launcher_name(&name)
            // An interpreter can be missing only for a moment (a venv being
            // recreated): require the launcher to be unused that long too.
            && entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|modified| now.duration_since(modified).unwrap_or_default() >= min_idle)
            && std::fs::read_to_string(&path)
                .ok()
                .and_then(|script| crate::runner_exe::launcher_interpreter(&script))
                .is_some_and(|python| !python.exists())
        {
            let _ = std::fs::remove_file(&path);
        }
    });
}

/// After this process extracted its shims to `own` for the first time:
/// clean up what other builds left in the per-user directory around it.
pub(crate) fn remove_stale_around(own: &Path) {
    if let Some(user_dir) = own.parent() {
        remove_stale(user_dir, own, MIN_IDLE, SystemTime::now());
    }
}

#[cfg(test)]
mod tests {
    use super::{lock_path, lock_shared, remove_if_unused, remove_stale};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pytest-rs-shim-lock-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    fn shim_dir(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("pytest")).unwrap();
        std::fs::write(dir.join("pytest").join("__init__.py"), "").unwrap();
        dir
    }

    /// As if the time is `idle` after every file here was last touched.
    fn later(idle: Duration) -> SystemTime {
        SystemTime::now() + idle
    }

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn removes_an_idle_unlocked_directory_and_its_lock_file() {
        let root = scratch("idle");
        let old = shim_dir(&root, "shims-0.0.1-0000000000000001");
        drop(lock_shared(&old).unwrap());
        assert!(remove_if_unused(&old, HOUR, later(2 * HOUR)));
        assert!(!old.exists());
        assert!(!lock_path(&old).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn keeps_a_directory_another_process_holds() {
        let root = scratch("held");
        let old = shim_dir(&root, "shims-0.0.1-0000000000000001");
        // A separate open file description, like another process's.
        let held = lock_shared(&old).unwrap();
        assert!(!remove_if_unused(&old, HOUR, later(2 * HOUR)));
        assert!(old.join("pytest").join("__init__.py").exists());
        drop(held);
        assert!(remove_if_unused(&old, HOUR, later(2 * HOUR)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn keeps_a_recently_used_directory() {
        let root = scratch("recent");
        let old = shim_dir(&root, "shims-0.0.1-0000000000000001");
        drop(lock_shared(&old).unwrap());
        assert!(!remove_if_unused(&old, HOUR, later(HOUR / 2)));
        assert!(old.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A directory from a build before the lock existed has no lock file:
    /// its own mtime decides.
    #[test]
    fn removes_an_idle_directory_without_a_lock_file() {
        let root = scratch("nolock");
        let old = shim_dir(&root, "shims-0.0.1-0000000000000001");
        assert!(!remove_if_unused(&old, HOUR, later(HOUR / 2)));
        assert!(remove_if_unused(&old, HOUR, later(2 * HOUR)));
        assert!(!old.exists());
        assert!(!lock_path(&old).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Removing a directory again (the same read_dir pass also lists its
    /// lock file) leaves nothing behind.
    #[test]
    fn removing_twice_does_not_recreate_the_lock_file() {
        let root = scratch("twice");
        let old = shim_dir(&root, "shims-0.0.1-0000000000000001");
        drop(lock_shared(&old).unwrap());
        assert!(remove_if_unused(&old, HOUR, later(2 * HOUR)));
        assert!(!remove_if_unused(&old, HOUR, later(2 * HOUR)));
        assert!(!lock_path(&old).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A process that waited on the lock while the directory was removed
    /// ends up holding a fresh lock file, not the unlinked one.
    #[test]
    fn a_waiter_relocks_after_removal() {
        let root = scratch("relock");
        let old = shim_dir(&root, "shims-0.0.1-0000000000000001");
        let path = lock_path(&old);
        let stale = super::open_lock(&path).unwrap();
        super::flock(&stale, libc::LOCK_SH).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(!super::is_current(&stale, &path));
        let held = lock_shared(&old).unwrap();
        assert!(super::is_current(&held, &path));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn remove_stale_spares_the_own_directory_and_other_entries() {
        let root = scratch("stale");
        let own = shim_dir(&root, "shims-0.0.2-0000000000000002");
        let _own_lock = lock_shared(&own).unwrap();
        let old = shim_dir(&root, "shims-0.0.1-0000000000000001");
        let unrelated = root.join("something-else");
        std::fs::create_dir_all(&unrelated).unwrap();
        // Launchers: one for an interpreter that exists, one for a gone one.
        let python = root.join("python");
        std::fs::write(&python, "").unwrap();
        let live = root.join("pytest-rs-00000000000000aa");
        std::fs::write(&live, crate::runner_exe::launcher_script(&python)).unwrap();
        let dead = root.join("pytest-rs-00000000000000bb");
        std::fs::write(
            &dead,
            crate::runner_exe::launcher_script(&root.join("gone").join("python")),
        )
        .unwrap();
        // An orphaned lock file.
        let orphan = lock_path(&root.join("shims-0.0.0-0000000000000000"));
        std::fs::write(&orphan, "").unwrap();

        remove_stale(&root, &own, HOUR, later(2 * HOUR));

        assert!(own.join("pytest").join("__init__.py").exists());
        assert!(lock_path(&own).exists());
        assert!(!old.exists());
        assert!(!lock_path(&old).exists());
        assert!(unrelated.exists());
        assert!(live.exists());
        assert!(!dead.exists());
        assert!(!orphan.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An interpreter missing for a moment (a venv being recreated) doesn't
    /// cost its launcher: it must also have been idle for `min_idle`.
    #[test]
    fn remove_stale_keeps_a_recent_launcher_of_a_missing_interpreter() {
        let root = scratch("recent-launcher");
        let own = shim_dir(&root, "shims-0.0.2-0000000000000002");
        let launcher = root.join("pytest-rs-00000000000000cc");
        std::fs::write(
            &launcher,
            crate::runner_exe::launcher_script(&root.join("gone").join("python")),
        )
        .unwrap();
        remove_stale(&root, &own, HOUR, later(HOUR / 2));
        assert!(launcher.exists());
        remove_stale(&root, &own, HOUR, later(2 * HOUR));
        assert!(!launcher.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
