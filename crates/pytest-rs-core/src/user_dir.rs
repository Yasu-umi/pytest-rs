//! pytest-rs's per-user scratch directory: the extracted shim packages
//! (`python::shim_root`) and the `PYTEST_RS_EXE` launcher (`runner_exe`).
//!
//! Both are code this process imports or executes without reading it first,
//! so the directory must belong to this user and be writable by nobody else.
//! A path shared by every user (directly under `/tmp` on Linux) would also
//! fail outright for the second user on a machine, who cannot create files in
//! the first user's directory.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// `$XDG_RUNTIME_DIR/pytest-rs` when that is set (a per-user 0700 tmpfs on
/// systemd Linux), else `<temp dir>/pytest-rs-<uid>`. Only computes the path;
/// [`ensure`] creates and checks it.
pub fn path() -> PathBuf {
    path_for(
        std::env::var_os("XDG_RUNTIME_DIR"),
        std::env::temp_dir(),
        current_uid(),
    )
}

/// [`path`], created (mode 0700) if missing and verified to be private.
pub fn ensure() -> std::io::Result<PathBuf> {
    let dir = path();
    ensure_private_dir(&dir)?;
    Ok(dir)
}

fn path_for(runtime_dir: Option<OsString>, temp_dir: PathBuf, uid: u32) -> PathBuf {
    match runtime_dir.filter(|dir| !dir.is_empty()) {
        Some(runtime) => PathBuf::from(runtime).join("pytest-rs"),
        None => temp_dir.join(format!("pytest-rs-{uid}")),
    }
}

#[allow(unsafe_code)]
fn current_uid() -> u32 {
    // SAFETY: getuid(2) takes no arguments and cannot fail.
    unsafe { libc::getuid() }
}

/// Create `dir` (mode 0700) unless it exists, then refuse it unless it is a
/// real directory (not a symlink) owned by this user with no group/other
/// write permission.
pub(crate) fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => {
            return Err(std::io::Error::new(
                err.kind(),
                format!("cannot create {}: {err}", dir.display()),
            ));
        }
    }
    let meta = std::fs::symlink_metadata(dir)?;
    let problem = if !meta.is_dir() {
        Some("is not a directory")
    } else if meta.uid() != current_uid() {
        Some("is owned by another user")
    } else if meta.mode() & 0o022 != 0 {
        Some("is writable by other users")
    } else {
        None
    };
    match problem {
        None => Ok(()),
        Some(problem) => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{} {problem}", dir.display()),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{ensure_private_dir, path_for};
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pytest-rs-user-dir-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    #[test]
    fn prefers_the_runtime_dir_and_falls_back_to_a_uid_named_temp_dir() {
        let tmp = PathBuf::from("/tmp");
        assert_eq!(
            path_for(Some(OsString::from("/run/user/1000")), tmp.clone(), 1000),
            Path::new("/run/user/1000/pytest-rs")
        );
        assert_eq!(
            path_for(None, tmp.clone(), 1000),
            Path::new("/tmp/pytest-rs-1000")
        );
        // An empty XDG_RUNTIME_DIR is unset, not the cwd.
        assert_eq!(
            path_for(Some(OsString::new()), tmp, 1001),
            Path::new("/tmp/pytest-rs-1001")
        );
    }

    #[test]
    fn creates_a_0700_dir_and_accepts_it_again() {
        let root = scratch("create");
        let dir = root.join("private");
        ensure_private_dir(&dir).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        ensure_private_dir(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_a_dir_others_can_write() {
        let root = scratch("shared");
        let dir = root.join("shared");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        let err = ensure_private_dir(&dir).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("writable by other users"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_a_symlink_or_a_file() {
        let root = scratch("symlink");
        let real = root.join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err = ensure_private_dir(&link).unwrap_err();
        assert!(err.to_string().contains("is not a directory"), "{err}");
        let file = root.join("file");
        std::fs::write(&file, "").unwrap();
        assert!(ensure_private_dir(&file).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Another user's directory can only be made with root; on a CI runner
    /// with passwordless sudo, chown one and check it is refused.
    #[test]
    fn refuses_a_dir_owned_by_another_user_when_sudo_is_available() {
        let sudo_ok = std::process::Command::new("sudo")
            .args(["-n", "true"])
            .output()
            .is_ok_and(|out| out.status.success());
        if !sudo_ok || std::env::var_os("CI").is_none() {
            return;
        }
        let root = scratch("owner");
        let dir = root.join("foreign");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let chowned = std::process::Command::new("sudo")
            .args(["-n", "chown", "0:0"])
            .arg(&dir)
            .status()
            .is_ok_and(|status| status.success());
        assert!(chowned, "sudo chown failed");
        let err = ensure_private_dir(&dir).unwrap_err();
        assert!(err.to_string().contains("owned by another user"), "{err}");
        let _ = std::process::Command::new("sudo")
            .args(["-n", "rm", "-rf"])
            .arg(&root)
            .status();
    }
}
