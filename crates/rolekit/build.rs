//! Embeds the git SHA of the build as `ROLEKIT_GIT_SHA` (GEN-4). `ROLEKIT_GIT_SHA` in the
//! environment wins; a tree without git gives `unknown`.
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=ROLEKIT_GIT_SHA");
    let from_git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    if let Some(head) = from_git(&["rev-parse", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={head}");
    }
    let sha = std::env::var("ROLEKIT_GIT_SHA")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| from_git(&["rev-parse", "--short=12", "HEAD"]))
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=ROLEKIT_GIT_SHA={sha}");
}
