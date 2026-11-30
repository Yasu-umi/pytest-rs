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
use std::sync::OnceLock;

static PATH: OnceLock<PathBuf> = OnceLock::new();

/// `$XDG_RUNTIME_DIR/pytest-rs` when that is an existing directory this user
/// owns (the per-user 0700 tmpfs of systemd Linux), else
/// `<temp dir>/pytest-rs-<uid>`. An inherited XDG_RUNTIME_DIR can belong to
/// someone else (`su` without `-`, `sudo -E`) or be gone (a tmux server that
/// outlived the login session), so it is only a preference.
///
/// Decided once per process: everything that writes shims or the launcher
/// gets the directory [`ensure`] checked, even if a test or conftest changes
/// `os.environ` later. Only computes the path; [`ensure`] creates and checks
/// it.
pub fn path() -> PathBuf {
    PATH.get_or_init(|| {
        path_for(
            std::env::var_os("XDG_RUNTIME_DIR"),
            std::env::temp_dir(),
            current_uid(),
        )
    })
    .clone()
}

/// [`path`], created (mode 0700) if missing and verified to be private.
pub fn ensure() -> std::io::Result<PathBuf> {
    let dir = path();
    ensure_private_dir(&dir)?;
    Ok(dir)
}

fn path_for(runtime_dir: Option<OsString>, temp_dir: PathBuf, uid: u32) -> PathBuf {
    match runtime_dir
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .filter(|dir| is_own_dir(dir, uid))
    {
        Some(runtime) => runtime.join("pytest-rs"),
        None => temp_dir.join(format!("pytest-rs-{uid}")),
    }
}

/// `dir` exists, is a directory (following a symlink, as the runtime dir may
/// be reached through one), belongs to `uid` and nobody else can write it.
fn is_own_dir(dir: &Path, uid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(dir)
        .is_ok_and(|meta| meta.is_dir() && meta.uid() == uid && meta.mode() & 0o022 == 0)
}

/// Why `parent` can't safely hold the private directory, if it can't: unless
/// it belongs to this user or root and other users can't write it (or it is
/// sticky, like `/tmp`), another user could rename the checked directory
/// away and put their own in its place after the check.
fn parent_problem(parent: &Path, uid: u32) -> std::io::Result<Option<&'static str>> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(parent).map_err(|err| {
        std::io::Error::new(
            err.kind(),
            format!("cannot stat {}: {err}", parent.display()),
        )
    })?;
    Ok(if meta.uid() != uid && meta.uid() != 0 {
        Some("is owned by another user")
    } else if meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0 {
        Some("is writable by other users and not sticky")
    } else {
        None
    })
}

#[allow(unsafe_code)]
fn current_uid() -> u32 {
    // SAFETY: getuid(2) takes no arguments and cannot fail.
    unsafe { libc::getuid() }
}

/// Create `dir` (mode 0700) unless it exists, then refuse it unless it is a
/// real directory (not a symlink) owned by this user with no group/other
/// write permission, in a parent nobody else can tamper with.
pub(crate) fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let uid = current_uid();
    if let Some(parent) = dir.parent().filter(|parent| !parent.as_os_str().is_empty())
        && let Some(problem) = parent_problem(parent, uid)?
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "{} {problem} (parent of {})",
                parent.display(),
                dir.display()
            ),
        ));
    }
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
    let meta = std::fs::symlink_metadata(dir).map_err(|err| {
        std::io::Error::new(err.kind(), format!("cannot stat {}: {err}", dir.display()))
    })?;
    let problem = if !meta.is_dir() {
        Some("is not a directory")
    } else if meta.uid() != uid {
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
    use super::{current_uid, ensure_private_dir, parent_problem, path_for};
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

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
    fn uses_an_existing_runtime_dir_of_this_user() {
        let root = scratch("runtime");
        let uid = current_uid();
        assert_eq!(
            path_for(
                Some(root.clone().into_os_string()),
                PathBuf::from("/tmp"),
                uid
            ),
            root.join("pytest-rs")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Unset, empty, gone (a tmux server outliving the login session), a
    /// file, or someone else's (`su` without `-`, `sudo -E`): all fall back
    /// to the uid-named temp dir.
    #[test]
    fn falls_back_to_a_uid_named_temp_dir() {
        let root = scratch("fallback");
        let tmp = PathBuf::from("/tmp");
        let uid = current_uid();
        let fallback = tmp.join(format!("pytest-rs-{uid}"));
        let file = root.join("file");
        std::fs::write(&file, "").unwrap();
        let candidates = [
            None,
            Some(OsString::new()),
            Some(root.join("missing").into_os_string()),
            Some(file.into_os_string()),
        ];
        for runtime in candidates {
            assert_eq!(
                path_for(runtime.clone(), tmp.clone(), uid),
                fallback,
                "{runtime:?}"
            );
        }
        // This user's, but others can write it.
        let open = root.join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(
            path_for(Some(open.into_os_string()), tmp.clone(), uid),
            fallback
        );
        // The same existing directory, but checked against another uid.
        assert_eq!(
            path_for(Some(root.clone().into_os_string()), tmp.clone(), uid + 1),
            tmp.join(format!("pytest-rs-{}", uid + 1))
        );
        let _ = std::fs::remove_dir_all(&root);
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

    /// A parent others can write lets them swap the checked directory out:
    /// refused unless sticky (like /tmp).
    #[test]
    fn refuses_a_parent_others_can_write_unless_it_is_sticky() {
        let root = scratch("parent");
        let open = root.join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        let err = ensure_private_dir(&open.join("pytest-rs")).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("not sticky"), "{err}");
        assert!(!open.join("pytest-rs").exists(), "created before the check");
        let sticky = root.join("sticky");
        std::fs::create_dir(&sticky).unwrap();
        std::fs::set_permissions(&sticky, std::fs::Permissions::from_mode(0o1777)).unwrap();
        ensure_private_dir(&sticky.join("pytest-rs")).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn errors_name_the_path() {
        let missing = scratch("missing").join("no").join("such");
        let err = ensure_private_dir(&missing.join("pytest-rs")).unwrap_err();
        assert!(
            err.to_string().contains(&*missing.to_string_lossy()),
            "{err}"
        );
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

    /// Another user's directory can only be made with root. CI runners have
    /// passwordless sudo, so there the test must run; elsewhere it says it
    /// skipped instead of passing silently.
    #[test]
    fn refuses_a_dir_owned_by_another_user_and_ignores_such_a_runtime_dir() {
        let sudo_ok = std::process::Command::new("sudo")
            .args(["-n", "true"])
            .output()
            .is_ok_and(|out| out.status.success());
        if !sudo_ok {
            assert!(
                std::env::var_os("CI").is_none(),
                "CI must run this test: passwordless sudo is unavailable"
            );
            eprintln!("skipped: needs passwordless sudo");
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
        // As a parent, root's is fine; a non-root other user's is not.
        assert_eq!(parent_problem(&dir, current_uid()).unwrap(), None);
        let theirs = root.join("theirs");
        std::fs::create_dir(&theirs).unwrap();
        let chowned = std::process::Command::new("sudo")
            .args(["-n", "chown", "65534"])
            .arg(&theirs)
            .status()
            .is_ok_and(|status| status.success());
        assert!(chowned, "sudo chown 65534 failed");
        assert_eq!(
            parent_problem(&theirs, current_uid()).unwrap(),
            Some("is owned by another user")
        );
        // An XDG_RUNTIME_DIR inherited from another user is not used.
        let tmp = PathBuf::from("/tmp");
        let uid = current_uid();
        assert_eq!(
            path_for(Some(dir.clone().into_os_string()), tmp.clone(), uid),
            tmp.join(format!("pytest-rs-{uid}"))
        );
        let _ = std::process::Command::new("sudo")
            .args(["-n", "rm", "-rf"])
            .arg(&root)
            .status();
    }
}
