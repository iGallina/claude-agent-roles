//! The `spawn command` wrapper (#35): run it under a time limit, in its own process group.
use crate::error::{DRIFT, ERR, Res, fail};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// The default of `ROLEKIT_SPAWN_TIMEOUT_SECS`. Bounds how long a stuck wrapper can run before
/// its process group is killed and the reservation is released.
pub const DEFAULT_LIMIT: Duration = Duration::from_secs(120);

fn drain(mut pipe: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

/// The last lines of `text`, at most `TAIL_CHARS` characters: the reason of a refusal is at the end.
fn tail(text: &str) -> String {
    const TAIL_LINES: usize = 10;
    const TAIL_CHARS: usize = 2000;
    let lines: Vec<&str> = text.trim().lines().collect();
    let last = lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n");
    let skip = last.chars().count().saturating_sub(TAIL_CHARS);
    last.chars().skip(skip).collect()
}

/// The exit status, stdout and stderr of a command that ended in time.
pub(crate) type Ran = (ExitStatus, Vec<u8>, Vec<u8>);

/// Runs `prog` in its own process group under `limit`, which covers the exit and the end of both
/// pipes (a background child can hold them open). `None`: it passed the limit and was killed.
pub(crate) fn timed<S: AsRef<std::ffi::OsStr>>(
    prog: &str,
    args: &[S],
    limit: Duration,
) -> std::io::Result<Option<Ran>> {
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let out = child.stdout.take().map(drain);
    let err = child.stderr.take().map(drain);
    let end = Instant::now() + limit;
    let finished = (|| {
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
                _ => return None,
            }
        };
        let read = |rx: Option<Receiver<Vec<u8>>>| {
            rx?.recv_timeout(end.saturating_duration_since(Instant::now()))
                .ok()
        };
        Some((status, read(out)?, read(err)?))
    })();
    if finished.is_none() {
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{}", child.id())])
            .stderr(Stdio::null())
            .status();
        let _ = child.kill();
        let _ = child.wait();
    }
    Ok(finished)
}

/// Runs the spawn command `prog`. Its stdout is the agent id; a non-zero exit refuses the spawn.
pub(super) fn run(prog: &str, lead: &[String], flags: &[String], limit: Duration) -> Res<String> {
    let args: Vec<&String> = lead.iter().chain(flags).collect();
    let finished =
        timed(prog, &args, limit).or_else(|e| fail(ERR, format!("spawn command {prog}: {e}")))?;
    let Some((status, stdout, stderr)) = finished else {
        return fail(
            ERR,
            format!(
                "spawn command {prog} refused the spawn: it passed the time limit of {} s \
                 (ROLEKIT_SPAWN_TIMEOUT_SECS) and its process group was killed",
                limit.as_secs()
            ),
        );
    };
    if !status.success() {
        return fail(
            ERR,
            format!(
                "spawn command {prog} refused the spawn ({status}): {}",
                tail(&String::from_utf8_lossy(&stderr))
            ),
        );
    }
    let agent = String::from_utf8_lossy(&stdout).trim().to_string();
    if agent.is_empty() {
        return fail(DRIFT, format!("spawn command {prog} printed no agent id"));
    }
    Ok(agent)
}
