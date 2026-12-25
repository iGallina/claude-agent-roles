//! #35: the Paseo adapter setting `spawn command`. A wrapper receives the flags of `paseo run`,
//! its stdout is the agent id, and a non-zero exit refuses the spawn.
use rolekit::adapters::paseo::{Daemon, ShellDaemon};
use rolekit::runner::SpawnSpec;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// A stand-in wrapper: logs one argument per line, prints `wrapped-agent-1`, exits with `$EXIT`.
fn wrapper(dir: &Path, exit: i32) -> String {
    let bin = dir.join("wrap");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do echo \"$a\" >> '{d}/args.log'; done\n\
             echo 'wrapper: boom' >&2\n\
             if [ {exit} -ne 0 ]; then exit {exit}; fi\necho wrapped-agent-1\n",
            d = dir.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    bin.to_str().unwrap().to_string()
}

/// A stand-in `paseo`: a spawn that reaches it prints `plain-agent-1`.
fn plain_paseo(dir: &Path) -> String {
    let bin = dir.join("paseo");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do echo \"$a\" >> '{d}/plain.log'; done\necho plain-agent-1\n",
            d = dir.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    bin.to_str().unwrap().to_string()
}

fn spec(dir: &Path) -> SpawnSpec {
    let brief = dir.join("brief.md");
    fs::write(&brief, "do the task").unwrap();
    let mut options = BTreeMap::new();
    options.insert("title".to_string(), "Task one".to_string());
    options.insert("new-workspace".to_string(), "worktree".to_string());
    options.insert("rolekit_session".to_string(), "sess-fixed-1".to_string());
    SpawnSpec {
        role: "worker+a".into(),
        provider: "provider-a".into(),
        model: "model-a1".into(),
        options,
        preset: String::new(),
        labels: vec!["role=worker+a".into(), "account=acct-1".into()],
        prompt_path: brief.display().to_string(),
    }
}

fn lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

#[test]
fn spawn_command_receives_every_flag_of_paseo_run() {
    let dir = tempfile::tempdir().unwrap();
    let w = wrapper(dir.path(), 0);
    let d = ShellDaemon::new("paseo-not-called").with_spawn_command(vec![
        w,
        "run".into(),
        "--tag=x".into(),
    ]);
    let session = d.run(&spec(dir.path())).unwrap();
    assert_eq!(session, "sess-fixed-1");
    let got = lines(&dir.path().join("args.log"));
    assert_eq!(&got[..3], ["run", "--tag=x", "--no-wait"], "{got:?}");
    for want in [
        "--provider",
        "provider-a",
        "--model",
        "model-a1",
        "--env",
        "ROLEKIT_SESSION=sess-fixed-1",
        "--label",
        "rolekit_session=sess-fixed-1",
        "--title",
        "Task one",
        "--new-workspace",
        "worktree",
        "role=worker+a",
        "account=acct-1",
    ] {
        assert!(got.iter().any(|a| a == want), "missing {want:?} in {got:?}");
    }
    assert_eq!(got.last().unwrap(), "do the task");
}

#[test]
fn spawn_command_nonzero_exit_refuses_with_a_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    let w = wrapper(dir.path(), 3);
    let d = ShellDaemon::new("paseo-not-called").with_spawn_command(vec![w.clone()]);
    let err = d.run(&spec(dir.path())).unwrap_err();
    assert!(err.msg.contains("spawn command"), "{}", err.msg);
    assert!(err.msg.contains(&w), "{}", err.msg);
    assert!(err.msg.contains("wrapper: boom"), "{}", err.msg);
}

#[test]
fn spawn_command_empty_stdout_is_a_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("silent");
    fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let d = ShellDaemon::new("paseo-not-called")
        .with_spawn_command(vec![bin.to_str().unwrap().to_string()]);
    let err = d.run(&spec(dir.path())).unwrap_err();
    assert!(err.msg.contains("spawn command"), "{}", err.msg);
}

#[test]
fn absent_setting_runs_paseo_run_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let p = plain_paseo(dir.path());
    let d = ShellDaemon::new(&p);
    assert_eq!(d.run(&spec(dir.path())).unwrap(), "sess-fixed-1");
    let got = lines(&dir.path().join("plain.log"));
    assert_eq!(&got[..2], ["run", "--no-wait"], "{got:?}");
    assert!(!dir.path().join("args.log").exists());
}

#[test]
fn an_empty_spawn_command_means_no_setting() {
    let dir = tempfile::tempdir().unwrap();
    let p = plain_paseo(dir.path());
    let d = ShellDaemon::new(&p).with_spawn_command(vec![]);
    assert_eq!(d.run(&spec(dir.path())).unwrap(), "sess-fixed-1");
    assert!(dir.path().join("plain.log").exists());
}

#[test]
fn the_setting_reads_a_json_argv() {
    use rolekit::adapters::paseo::parse_spawn_command;
    assert_eq!(parse_spawn_command(None).unwrap(), Vec::<String>::new());
    assert_eq!(
        parse_spawn_command(Some("  ")).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        parse_spawn_command(Some(r#"["wrap","run"]"#)).unwrap(),
        ["wrap", "run"]
    );
    for bad in ["wrap run", r#"{"a":1}"#, r#"["wrap", 3]"#, r#"[""]"#] {
        let err = parse_spawn_command(Some(bad)).unwrap_err();
        assert!(
            err.msg.contains("ROLEKIT_SPAWN_COMMAND"),
            "{bad}: {}",
            err.msg
        );
    }
}

fn script(dir: &Path, name: &str, body: &str) -> String {
    let bin = dir.join(name);
    fs::write(&bin, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    bin.to_str().unwrap().to_string()
}

fn timed_out(body: &str) {
    let dir = tempfile::tempdir().unwrap();
    let w = script(dir.path(), "slow", body);
    let d = ShellDaemon::new("true")
        .with_spawn_command(vec![w])
        .with_spawn_timeout(std::time::Duration::from_secs(1));
    let start = std::time::Instant::now();
    let err = d.run(&spec(dir.path())).unwrap_err();
    assert!(start.elapsed().as_secs() < 15, "{:?}", start.elapsed());
    assert!(err.msg.contains("time limit of 1 s"), "{}", err.msg);
    assert!(err.msg.contains("ROLEKIT_SPAWN_TIMEOUT_SECS"), "{}", err.msg);
}

#[test]
fn a_wrapper_over_the_time_limit_is_killed_and_refused() {
    timed_out("sleep 30\necho late-agent\n");
}

#[test]
fn a_background_child_that_holds_stdout_counts_against_the_time_limit() {
    timed_out("sleep 30 &\necho wrapped-agent-1\n");
}
