#![cfg(target_os = "macos")]
//! Release prep, Step 6: on macOS `/System/Volumes/Data<path>` is a firmlink alias of `<path>`
//! that `canonicalize` keeps. A token file named through it must still count as inside the home.
use std::process::Command;

#[test]
fn token_file_through_data_volume_alias_is_inside_home() {
    if !std::path::Path::new("/System/Volumes/Data").is_dir() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    let cfg = tempfile::tempdir().unwrap();
    let real = home.path().canonicalize().unwrap();
    let alias = format!("/System/Volumes/Data{}/tok", real.display());
    let run = |args: &[&str], tok: Option<&str>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rolekit"));
        c.args(args)
            .current_dir(user.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", user.path())
            .env("XDG_CONFIG_HOME", cfg.path())
            .env("ROLEKIT_HOME", home.path())
            .env("ROLEKIT_RUNNER", "fake");
        if let Some(t) = tok {
            c.env("ROLEKIT_OPERATOR_TOKEN_FILE", t);
        }
        c.output().unwrap()
    };
    assert_eq!(run(&["init"], None).status.code(), Some(0));
    let o = run(&["operator", "init"], Some(&alias));
    assert_eq!(
        o.status.code(),
        Some(2),
        "alias path must be refused: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!real.join("tok").exists(), "token landed inside the home");
}
