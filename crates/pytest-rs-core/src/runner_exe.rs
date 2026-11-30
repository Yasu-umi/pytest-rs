//! The command that starts this runner again: `-n` workers spawned rather
//! than forked, `--looponfail` reruns, and pytester's subprocess runs
//! (`PYTEST_RS_EXE`).
//!
//! Normally that is this process's own executable (`pytest-rs-bin`). When
//! the engine is instead loaded as an extension module by the user's
//! `python` (`python -m pytest_rs`), the executable is the interpreter, so
//! the runner is restarted through a small launcher script that runs
//! `python -m pytest_rs` with the same interpreter.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static HOST_PYTHON: OnceLock<PathBuf> = OnceLock::new();

/// Record that the engine runs inside `python` (the given interpreter)
/// rather than in its own binary. Called once by the extension module's
/// entry point before the run starts.
pub fn register_host_python(python: PathBuf) {
    let _ = HOST_PYTHON.set(python);
}

/// The interpreter hosting the engine, if it runs as an extension module.
pub fn host_python() -> Option<&'static Path> {
    HOST_PYTHON.get().map(PathBuf::as_path)
}

/// Path of an executable that starts this runner with the given arguments.
pub fn runner_exe() -> std::io::Result<PathBuf> {
    match host_python() {
        None => std::env::current_exe(),
        Some(python) => host_launcher(python),
    }
}

/// `<shim root>/host-<hash>/pytest-rs`: `exec <python> -m pytest_rs "$@"`.
/// Written once per interpreter path; the shim root is already named by
/// version and content hash, so a stale launcher never outlives a release.
fn host_launcher(python: &Path) -> std::io::Result<PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    python.hash(&mut hasher);
    let dir = crate::python::shim_root().join(format!("host-{:016x}", hasher.finish()));
    let path = dir.join("pytest-rs");
    if path.is_file() {
        return Ok(path);
    }
    std::fs::create_dir_all(&dir)?;
    let quoted = python.to_string_lossy().replace('\'', r"'\''");
    let script = format!("#!/bin/sh\nexec '{quoted}' -m pytest_rs \"$@\"\n");
    // Write under a unique name and rename into place, so a concurrent run
    // never executes a half-written script.
    let tmp = dir.join(format!("pytest-rs.{}.tmp", std::process::id()));
    std::fs::write(&tmp, script)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}
