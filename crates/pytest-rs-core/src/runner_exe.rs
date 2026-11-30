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

/// `<shim root>/host-<hash>/pytest-rs`: a script that runs `python -m
/// pytest_rs` with the given interpreter. Written once per interpreter;
/// the shim root is already named by version and content hash, so a stale
/// launcher never outlives a release.
fn host_launcher(python: &Path) -> std::io::Result<PathBuf> {
    use std::hash::{Hash, Hasher};
    // Keyed by the script itself (which names the interpreter), so a
    // launcher written by an older format is never reused.
    let script = launcher_script(python);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    script.hash(&mut hasher);
    let dir = crate::python::shim_root().join(format!("host-{:016x}", hasher.finish()));
    let path = dir.join("pytest-rs");
    if path.is_file() {
        return Ok(path);
    }
    std::fs::create_dir_all(&dir)?;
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

/// The launcher's text. A `#!<python>` script, like a pip console script,
/// so the runner is the shebang's direct child: going through `/bin/sh`
/// (bash on macOS) makes pexpect-driven `--pdb` sessions hang after EOF.
/// Like a console script it guards on `__name__`: the script is `__main__`,
/// which multiprocessing / anyio worker processes re-import.
/// An interpreter path a shebang can't hold (whitespace, or longer than
/// Linux's 255-byte limit leaves room for) falls back to `/bin/sh` the way
/// pip's launchers do.
fn launcher_script(python: &Path) -> String {
    let python = python.to_string_lossy();
    if python.len() < 200 && !python.contains(char::is_whitespace) {
        format!(
            "#!{python}\nimport sys\nfrom pytest_rs.__main__ import main\n\nif __name__ == \"__main__\":\n    sys.exit(main())\n"
        )
    } else {
        let quoted = python.replace('\'', r"'\''");
        format!("#!/bin/sh\nexec '{quoted}' -m pytest_rs \"$@\"\n")
    }
}

#[cfg(test)]
mod tests {
    use super::launcher_script;
    use std::path::Path;

    #[test]
    fn launcher_uses_the_interpreter_as_shebang() {
        let script = launcher_script(Path::new("/venv/bin/python"));
        assert!(script.starts_with("#!/venv/bin/python\n"), "{script}");
    }

    #[test]
    fn launcher_falls_back_to_sh_for_paths_with_spaces() {
        let script = launcher_script(Path::new("/my venv/bin/python"));
        assert_eq!(
            script,
            "#!/bin/sh\nexec '/my venv/bin/python' -m pytest_rs \"$@\"\n"
        );
    }
}
