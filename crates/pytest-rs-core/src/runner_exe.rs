//! How to start this runner again: `-n` workers spawned rather than forked,
//! `--looponfail` reruns, and pytester's subprocess runs / `pytest.main`
//! (`PYTEST_RS_EXE`).
//!
//! Normally that is this process's own executable (`pytest-rs-bin`). When
//! the engine is instead loaded as an extension module by the user's
//! `python` (`python -m pytest_rs`), the executable is the interpreter:
//! workers and reruns are started as `<python> -m pytest_rs ...`, and
//! `PYTEST_RS_EXE` (one executable path, which pytester also interpolates
//! into a pexpect command line) points at a small per-user launcher script.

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

/// A command that starts this runner; append the run's arguments to it.
/// Writes no files.
pub fn runner_command() -> std::io::Result<std::process::Command> {
    Ok(match host_python() {
        None => std::process::Command::new(std::env::current_exe()?),
        Some(python) => {
            let mut command = std::process::Command::new(python);
            command.args(["-m", "pytest_rs"]);
            command
        }
    })
}

/// A single executable path that starts this runner (`PYTEST_RS_EXE`).
/// Under a python host this is a launcher script in a private per-user
/// directory, written on first use.
pub fn runner_exe() -> std::io::Result<PathBuf> {
    match host_python() {
        None => std::env::current_exe(),
        Some(python) => host_launcher(&launcher_dir()?, python),
    }
}

/// `$XDG_RUNTIME_DIR/pytest-rs`, else `<temp>/pytest-rs-<uid>`: owned by
/// this user and not writable by anyone else, since its scripts are run
/// without being read first. A shared directory would also fail for the
/// second user on a machine (the first one owns it).
fn launcher_dir() -> std::io::Result<PathBuf> {
    let dir = match std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        Some(runtime) => PathBuf::from(runtime).join("pytest-rs"),
        None => std::env::temp_dir().join(format!("pytest-rs-{}", current_uid())),
    };
    ensure_private_dir(&dir)?;
    Ok(dir)
}

#[allow(unsafe_code)]
fn current_uid() -> u32 {
    // SAFETY: getuid(2) takes no arguments and cannot fail.
    unsafe { libc::getuid() }
}

/// Create `dir` (mode 0700) unless it exists, then refuse it unless it is a
/// real directory owned by this user with no group/other write permission.
fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != current_uid() || meta.mode() & 0o022 != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{} is not a private directory of this user", dir.display()),
        ));
    }
    Ok(())
}

/// `<dir>/pytest-rs-<hash>`: the launcher for `python`, keyed by the
/// script's text (which names the interpreter), so a launcher written in an
/// older format is never reused.
fn host_launcher(dir: &Path, python: &Path) -> std::io::Result<PathBuf> {
    use std::hash::{Hash, Hasher};
    let script = launcher_script(python);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    script.hash(&mut hasher);
    let path = dir.join(format!("pytest-rs-{:016x}", hasher.finish()));
    if path.is_file() {
        return Ok(path);
    }
    // Write under a unique name and rename into place, so a concurrent run
    // never executes a half-written script.
    let tmp = dir.join(format!(".pytest-rs.{}.tmp", std::process::id()));
    std::fs::write(&tmp, script)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700))?;
    }
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// The longest `#!...\n` line the kernel honors: 127 bytes on Linux before
/// 5.1 (still RHEL 8, Amazon Linux 2), 512 on macOS — pip's (distlib's)
/// limits for console scripts.
const MAX_SHEBANG: usize = if cfg!(target_os = "macos") { 512 } else { 127 };

/// The launcher's text. A `#!<python>` script, like a pip console script,
/// so the runner is the shebang's direct child: going through `/bin/sh`
/// (bash on macOS) makes pexpect-driven `--pdb` sessions hang after EOF.
/// Like a console script it guards on `__name__`: the script is `__main__`,
/// which multiprocessing / anyio worker processes re-import. An interpreter
/// path a shebang can't hold (whitespace, or too long) falls back to
/// `/bin/sh` the way pip's launchers do.
fn launcher_script(python: &Path) -> String {
    let python = python.to_string_lossy();
    let shebang = format!("#!{python}\n");
    if shebang.len() <= MAX_SHEBANG && !python.contains(char::is_whitespace) {
        format!(
            "{shebang}import sys\nfrom pytest_rs.__main__ import main\n\nif __name__ == \"__main__\":\n    sys.exit(main())\n"
        )
    } else {
        let quoted = python.replace('\'', r"'\''");
        format!("#!/bin/sh\nexec '{quoted}' -m pytest_rs \"$@\"\n")
    }
}

#[cfg(test)]
mod tests {
    use super::{ensure_private_dir, host_launcher, launcher_script};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pytest-rs-runner-exe-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    #[test]
    fn launcher_uses_the_interpreter_as_shebang() {
        let script = launcher_script(Path::new("/venv/bin/python"));
        assert!(script.starts_with("#!/venv/bin/python\n"), "{script}");
        assert!(script.contains("if __name__ == \"__main__\":"), "{script}");
    }

    #[test]
    fn launcher_falls_back_to_sh_for_paths_with_spaces_or_too_long() {
        let script = launcher_script(Path::new("/my venv/bin/python"));
        assert_eq!(
            script,
            "#!/bin/sh\nexec '/my venv/bin/python' -m pytest_rs \"$@\"\n"
        );
        let long = format!("/{}/bin/python", "d".repeat(600));
        assert!(launcher_script(Path::new(&long)).starts_with("#!/bin/sh\n"));
    }

    /// The /bin/sh fallback really runs `<python> -m pytest_rs ARGS`.
    #[test]
    fn sh_fallback_launcher_execs_the_interpreter_with_the_arguments() {
        let root = scratch("sh");
        let bindir = root.join("a b");
        std::fs::create_dir_all(&bindir).unwrap();
        let fake_python = bindir.join("python");
        std::fs::write(&fake_python, "#!/bin/sh\necho \"$@\"\n").unwrap();
        std::fs::set_permissions(&fake_python, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dir = root.join("launchers");
        ensure_private_dir(&dir).unwrap();
        let launcher = host_launcher(&dir, &fake_python).unwrap();
        let out = std::process::Command::new(&launcher)
            .args(["-q", "x y"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "-m pytest_rs -q x y\n"
        );
        // Reused, not rewritten, on the next call.
        assert_eq!(host_launcher(&dir, &fake_python).unwrap(), launcher);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn launcher_dir_is_created_private_and_a_writable_one_is_refused() {
        let root = scratch("perm");
        let private = root.join("private");
        ensure_private_dir(&private).unwrap();
        let mode = std::fs::metadata(&private).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let shared = root.join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
        let err = ensure_private_dir(&shared).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        let _ = std::fs::remove_dir_all(&root);
    }
}
