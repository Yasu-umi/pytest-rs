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
/// Under a python host this is a launcher script in the private per-user
/// directory (`user_dir`), written on first use.
pub fn runner_exe() -> std::io::Result<PathBuf> {
    match host_python() {
        None => std::env::current_exe(),
        Some(python) => host_launcher(&crate::user_dir::ensure()?, python),
    }
}

/// Prefix of a launcher's name in the per-user directory.
const LAUNCHER_PREFIX: &str = "pytest-rs-";

/// `<dir>/pytest-rs-<hash>`: the launcher for `python`, keyed by the
/// script's text (which names the interpreter), so a launcher written in an
/// older format is never reused.
fn host_launcher(dir: &Path, python: &Path) -> std::io::Result<PathBuf> {
    use std::hash::{Hash, Hasher};
    let script = launcher_script(python);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    script.hash(&mut hasher);
    let path = dir.join(format!("{LAUNCHER_PREFIX}{:016x}", hasher.finish()));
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
pub(crate) fn launcher_script(python: &Path) -> String {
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

/// Whether `name` is a launcher's file name (`pytest-rs-<16 hex digits>`).
pub(crate) fn is_launcher_name(name: &str) -> bool {
    name.strip_prefix(LAUNCHER_PREFIX)
        .is_some_and(|hash| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The interpreter a launcher written by [`launcher_script`] starts, read
/// back from its text; `None` for anything else.
pub(crate) fn launcher_interpreter(script: &str) -> Option<PathBuf> {
    let mut lines = script.lines();
    let python = lines.next()?.strip_prefix("#!")?;
    if python != "/bin/sh" {
        return Some(PathBuf::from(python));
    }
    let quoted = lines
        .next()?
        .strip_prefix("exec '")?
        .strip_suffix("' -m pytest_rs \"$@\"")?;
    Some(PathBuf::from(quoted.replace(r"'\''", "'")))
}

#[cfg(test)]
mod tests {
    use super::{host_launcher, is_launcher_name, launcher_interpreter, launcher_script};
    use crate::user_dir::ensure_private_dir;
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

    /// The interpreter is read back from both launcher forms.
    #[test]
    fn launcher_interpreter_round_trips() {
        let long = format!("/{}/bin/python", "d".repeat(600));
        [
            "/venv/bin/python",
            "/my venv/bin/python",
            "/it's/python",
            &long,
        ]
        .into_iter()
        .for_each(|python| {
            assert_eq!(
                launcher_interpreter(&launcher_script(Path::new(python))),
                Some(PathBuf::from(python)),
                "{python}"
            );
        });
        assert_eq!(launcher_interpreter("#!/bin/sh\necho hi\n"), None);
        assert_eq!(launcher_interpreter("not a script"), None);
        assert!(is_launcher_name("pytest-rs-0123456789abcdef"));
        assert!(!is_launcher_name("pytest-rs-0123"));
        assert!(!is_launcher_name("shims-0.0.18-0123456789abcdef"));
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
}
