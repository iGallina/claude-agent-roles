//! Isolation guard (principle P9). Every command except `--help` and `--version` calls `check`
//! before it opens a file. It refuses an unset `ROLEKIT_HOME` and a real home directory.
use crate::error::{ISOLATION, Res, fail};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

pub const HOME_VAR: &str = "ROLEKIT_HOME";

/// Pure form: `rolekit_home` is the value of `ROLEKIT_HOME`, `user_home` the value of `HOME`.
/// Returns the accepted home. Exit code `ISOLATION` for every refusal.
pub fn check_with(rolekit_home: Option<OsString>, user_home: Option<OsString>) -> Res<PathBuf> {
    let refuse = |why: String| {
        fail(
            ISOLATION,
            format!(
                "isolation guard: {why}. Set {HOME_VAR} to a sandbox directory (rolekit init --sandbox)"
            ),
        )
    };
    let Some(raw) = rolekit_home.filter(|v| !v.is_empty()) else {
        return refuse(format!("{HOME_VAR} is unset"));
    };
    let home = PathBuf::from(raw);
    if !home.is_absolute() {
        return refuse(format!(
            "{HOME_VAR} must be an absolute path, got {}",
            home.display()
        ));
    }
    if let Some(user) = user_home
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|u| u.is_absolute())
    {
        let mine = resolve(&home);
        for real in [user.clone(), user.join(".paseo"), user.join(".rolekit")] {
            if mine == resolve(&real) {
                return refuse(format!(
                    "{HOME_VAR} is the real home directory {}",
                    real.display()
                ));
            }
        }
    }
    Ok(home)
}

/// Lexical clean (`.`, `..`, trailing slash), then the symlink target of the deepest existing ancestor.
fn resolve(p: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            other => clean.push(other.as_os_str()),
        }
    }
    let mut tail = Vec::new();
    let mut base = clean.as_path();
    loop {
        if let Ok(real) = base.canonicalize() {
            return tail.iter().rev().fold(real, |acc, t| acc.join(t));
        }
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_owned());
                base = parent;
            }
            _ => return clean,
        }
    }
}

/// Reads `ROLEKIT_HOME` and `HOME` from the environment.
pub fn check() -> Res<PathBuf> {
    check_with(std::env::var_os(HOME_VAR), std::env::var_os("HOME"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(home: Option<&str>, user: Option<&str>) -> Res<PathBuf> {
        check_with(home.map(Into::into), user.map(Into::into))
    }

    #[test]
    fn unset_is_refused() {
        assert_eq!(run(None, Some("/srv/u1")).unwrap_err().code, ISOLATION);
    }

    #[test]
    fn empty_is_refused() {
        assert_eq!(run(Some(""), Some("/srv/u1")).unwrap_err().code, ISOLATION);
    }

    #[test]
    fn relative_is_refused() {
        assert_eq!(
            run(Some("tmp/x"), Some("/srv/u1")).unwrap_err().code,
            ISOLATION
        );
    }

    #[test]
    fn default_homes_are_refused() {
        for p in [
            "/srv/u1/.paseo",
            "/srv/u1/.rolekit",
            "/srv/u1",
            "/srv/u1/",
            "/srv/u1/.paseo/",
            "/srv/u1/./.paseo",
            "/srv/u1/a/../.rolekit",
        ] {
            assert_eq!(
                run(Some(p), Some("/srv/u1")).unwrap_err().code,
                ISOLATION,
                "{p}"
            );
        }
    }

    #[test]
    fn a_symlink_to_the_real_home_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err = run(Some(link.to_str().unwrap()), Some(real.to_str().unwrap())).unwrap_err();
        assert_eq!(err.code, ISOLATION);
    }

    #[test]
    fn a_temp_dir_is_accepted() {
        let d = tempfile::tempdir().unwrap();
        let got = run(Some(d.path().to_str().unwrap()), Some("/srv/u1")).unwrap();
        assert_eq!(got, d.path());
    }

    #[test]
    fn a_dir_below_the_real_home_is_accepted() {
        assert!(run(Some("/srv/u1/sandbox"), Some("/srv/u1")).is_ok());
    }
}
