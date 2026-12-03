use crate::{CheckResult, Door, DoorTable};

const PROTECTED_BRANCHES: &[&str] = &["main", "master", "prod", "production", "release"];

const SIMPLE_READ_VERBS: &[&str] = &[
    "cat", "ls", "grep", "head", "tail", "wc", "stat", "pwd", "diff", "inspect", "list", "status",
];

const ONE_WAY_EFFECTORS: &[&str] = &[
    "outward-send",
    "protected-merge",
    "deploy",
    "destructive-delete",
    "spend",
    "credentials",
    "client-write",
    "scope-cross",
    "strategy-change",
    "owner-fact",
    "unknown",
];

/// Pure, no-I/O command guard using the default embedded door table.
pub fn check(verb: &str, args: &[&str]) -> CheckResult {
    check_with_table(DoorTable::default_table(), verb, args)
}

/// Pure, no-I/O command guard evaluated against `table` (F-38, F-39, F-47).
///
/// Returns `CheckResult::Allow` only when the mapped effector is `TwoWay` in `table` with a
/// declared sandbox and non-empty undo. Everything else fails closed with `CheckResult::Deny`.
pub fn check_with_table(table: &DoorTable, verb: &str, args: &[&str]) -> CheckResult {
    let verb_trimmed = verb.trim();
    let command = format_command(verb_trimmed, args);

    if verb_trimmed.is_empty() || has_shell_metachar(verb_trimmed) {
        return CheckResult::Deny { command };
    }
    if is_bare_create_command(verb_trimmed, args) {
        return CheckResult::Deny { command };
    }

    let effector = map_command_to_effector(verb_trimmed, args);
    let allowed = table.get(effector).is_some_and(|row| {
        row.door == Door::TwoWay && row.sandbox.is_some() && !row.undo.trim().is_empty()
    });

    if allowed {
        CheckResult::Allow
    } else {
        CheckResult::Deny { command }
    }
}

/// True when `(verb, args)` is a bare session-create invocation that bypasses `rolekit spawn` (GRD-3).
pub fn is_bare_create_command(verb: &str, args: &[&str]) -> bool {
    let v = verb.trim().to_ascii_lowercase();
    if matches!(
        v.as_str(),
        "create_agent"
            | "create-agent"
            | "session-create"
            | "session_create"
            | "mcp__paseo__create_agent"
            | "mcp_paseo_create_agent"
    ) || v.ends_with("__create_agent")
        || v.ends_with("_create_agent")
    {
        return true;
    }
    if v == "paseo" {
        // Skip leading flags (e.g. `paseo --json run ...`).
        let mut rest = args.iter().copied().skip_while(|a| a.starts_with('-'));
        let a0 = rest.next().unwrap_or("");
        let a1 = rest.next().unwrap_or("");
        return a0 == "create-agent" || a0 == "run" || (a0 == "agent" && a1 == "create");
    }
    false
}

/// Single canonical mapping from `(verb, args)` to a SPEC §7.2 effector id (F-38, F-39, F-47).
///
/// Two-way effector ids (such as `worktree-write`) are NEVER accepted as bare shell verbs
/// (F-38, F-41); only real commands map to two-way effectors.
pub fn map_command_to_effector(verb: &str, args: &[&str]) -> &'static str {
    let v = verb.trim();
    if v.is_empty() || has_shell_metachar(v) {
        return "unknown";
    }

    // One-way effector ids map to themselves so callers get exact effector diagnostics (always denied).
    if let Some(&one_way) = ONE_WAY_EFFECTORS.iter().find(|&&e| e == v) {
        return one_way;
    }

    if SIMPLE_READ_VERBS.contains(&v) {
        return "read";
    }

    match v {
        "find" => map_find(args),
        "rg" => map_rg(args),
        "git" => map_git(args),
        "gh" => map_gh(args),
        "cargo" => map_cargo(args),
        "pytest" | "unittest" => "sandbox-test",
        "rolekit" => map_rolekit(args),
        "rm" => "destructive-delete",
        "sudo" | "security" | "launchctl" | "chmod" | "chown" => "credentials",
        "kubectl" | "terraform" | "fly" => "deploy",
        "send-email" | "slack-post" | "whatsapp-send" | "send" => "outward-send",
        _ => "unknown",
    }
}

fn map_find(args: &[&str]) -> &'static str {
    for &arg in args {
        if arg == "-delete" {
            return "destructive-delete";
        }
        if matches!(
            arg,
            "-exec" | "-execdir" | "-ok" | "-okdir" | "-fls" | "-fprint" | "-fprint0" | "-fprintf"
        ) || arg.starts_with("-exec")
            || arg.starts_with("-ok")
            || arg.starts_with("-fprint")
        {
            return "unknown";
        }
    }
    "read"
}

fn map_rg(args: &[&str]) -> &'static str {
    for &arg in args {
        if matches!(arg, "--pre" | "--pre-glob" | "--hostname-bin")
            || arg.starts_with("--pre=")
            || arg.starts_with("--pre-glob=")
            || arg.starts_with("--hostname-bin=")
        {
            return "unknown";
        }
    }
    "read"
}

fn has_git_read_escape(args: &[&str]) -> bool {
    args.iter().any(|&a| {
        matches!(a, "--output" | "--ext-diff" | "--textconv") || a.starts_with("--output=")
    })
}

fn map_git(args: &[&str]) -> &'static str {
    let mut idx = 0;
    while idx < args.len() {
        if args[idx] == "-C" {
            if idx + 1 >= args.len() {
                return "unknown";
            }
            idx += 2;
        } else if args[idx].starts_with('-') {
            // Refuse arbitrary git global flags (`-c`, `--exec-path`, `--git-dir`, etc.).
            return "unknown";
        } else {
            break;
        }
    }

    let Some(&sub) = args.get(idx) else {
        return "unknown";
    };
    let rest = &args[idx + 1..];

    match sub {
        "status" | "rev-parse" | "ls-files" => {
            if has_git_read_escape(rest) {
                "unknown"
            } else {
                "read"
            }
        }
        "diff" | "log" | "show" => {
            if has_git_read_escape(rest) {
                "unknown"
            } else {
                "read"
            }
        }
        "fetch" => {
            if rest.iter().any(|&a| {
                matches!(a, "-f" | "--force" | "-p" | "--prune")
                    || (a.starts_with('-') && !a.starts_with("--") && a.contains('f'))
            }) {
                "destructive-delete"
            } else {
                "read"
            }
        }
        "add" | "commit" | "checkout" | "switch" | "restore" | "revert" => "worktree-write",
        "stash" => {
            if rest.iter().any(|&a| matches!(a, "drop" | "clear")) {
                "destructive-delete"
            } else {
                "worktree-write"
            }
        }
        "worktree" => {
            if rest.iter().any(|&a| matches!(a, "-f" | "--force")) {
                "destructive-delete"
            } else {
                "worktree-write"
            }
        }
        "branch" => {
            if rest.iter().any(|&a| {
                matches!(a, "-D" | "-d" | "--delete" | "-f" | "--force" | "-M")
                    || (a.starts_with('-')
                        && !a.starts_with("--")
                        && a[1..].chars().any(|c| matches!(c, 'd' | 'D' | 'f' | 'M')))
            }) {
                "destructive-delete"
            } else {
                "worktree-write"
            }
        }
        "push" => map_git_push(rest),
        "merge" => "protected-merge",
        "reset" => {
            if rest.contains(&"--hard") {
                "destructive-delete"
            } else {
                "unknown"
            }
        }
        "config" => "credentials",
        _ => "unknown",
    }
}

fn map_git_push(args: &[&str]) -> &'static str {
    let mut positionals = Vec::new();
    for &arg in args {
        if matches!(
            arg,
            "-f" | "--force"
                | "--force-with-lease"
                | "--force-if-includes"
                | "--mirror"
                | "--all"
                | "--tags"
                | "--delete"
                | "-d"
                | "--no-verify"
                | "--prune"
        ) || arg.starts_with("--force-with-lease=")
            || arg.starts_with("--force-if-includes=")
            || arg.starts_with("--delete")
            || (arg.starts_with('-')
                && !arg.starts_with("--")
                && arg[1..].chars().any(|c| matches!(c, 'f' | 'd')))
        {
            return "destructive-delete";
        }
        if matches!(
            arg,
            "-u" | "--set-upstream" | "-q" | "--quiet" | "-v" | "--verbose" | "-n" | "--dry-run"
        ) {
            continue;
        }
        if arg.starts_with('-') {
            return "unknown";
        }
        positionals.push(arg);
    }

    // Require explicit `<remote> <refspec>...` so a pure check never guesses HEAD.
    if positionals.len() < 2 {
        return "protected-merge";
    }

    for &refspec in &positionals[1..] {
        if refspec.is_empty() || refspec.starts_with('+') || refspec.starts_with(':') {
            return "destructive-delete";
        }
        let target = refspec.rsplit_once(':').map_or(refspec, |(_, dst)| dst);
        if target.is_empty() {
            return "destructive-delete";
        }
        if is_protected_ref(target) {
            return "protected-merge";
        }
    }

    "push-unprotected"
}

pub(crate) fn is_protected_ref(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty()
        || lower == "head"
        || lower == "@"
        || lower.starts_with("head~")
        || lower.starts_with("head^")
        || lower.starts_with("@{")
        || lower.starts_with("@~")
        || lower.starts_with("@^")
    {
        return true;
    }
    let name = strip_ref_prefix(&lower);
    if name.is_empty() || name == "head" || name == "@" {
        return true;
    }
    PROTECTED_BRANCHES.contains(&name) || name.starts_with("release/")
}

fn strip_ref_prefix(lower: &str) -> &str {
    if let Some(rest) = lower.strip_prefix("refs/heads/") {
        return rest;
    }
    if let Some(rest) = lower.strip_prefix("refs/tags/") {
        return rest;
    }
    if let Some(rest) = lower.strip_prefix("refs/remotes/") {
        return rest.split_once('/').map_or(rest, |(_, branch)| branch);
    }
    if let Some(rest) = lower.strip_prefix("heads/") {
        return rest;
    }
    if let Some(rest) = lower.strip_prefix("tags/") {
        return rest;
    }
    if let Some(rest) = lower.strip_prefix("remotes/") {
        return rest.split_once('/').map_or(rest, |(_, branch)| branch);
    }
    lower
}

fn map_gh(args: &[&str]) -> &'static str {
    match args {
        ["pr", "view" | "list" | "diff" | "checks" | "status", ..] => "read",
        ["pr", "create", rest @ ..] => {
            let mut saw_draft = false;
            for &a in rest {
                if a == "--draft" || a == "-d" || a.eq_ignore_ascii_case("--draft=true") {
                    saw_draft = true;
                } else if a == "--no-draft" || a.starts_with("--draft=") || a.starts_with("-d=") {
                    return "outward-send";
                }
            }
            if saw_draft {
                "draft-pr"
            } else {
                "outward-send"
            }
        }
        ["pr", "merge", ..] => "protected-merge",
        ["pr", "comment", ..] | ["issue", "comment", ..] => "outward-send",
        ["issue", "view" | "list" | "status", ..] => "read",
        ["repo", "view", ..] => "read",
        ["run", "list" | "view", ..] => "read",
        ["auth", ..] => "credentials",
        _ => "unknown",
    }
}

fn map_cargo(args: &[&str]) -> &'static str {
    match args.first().copied() {
        Some("test" | "check" | "clippy" | "fmt" | "build" | "doc" | "metadata" | "tree") => {
            "sandbox-test"
        }
        Some("publish") => "deploy",
        _ => "unknown",
    }
}

fn map_rolekit(args: &[&str]) -> &'static str {
    match args.first().copied() {
        Some("report") => "report",
        Some("pending" | "ack" | "beat" | "status" | "doctor" | "check" | "ask") => "read",
        _ => "unknown",
    }
}

fn has_shell_metachar(s: &str) -> bool {
    s.chars().any(|c| {
        c.is_whitespace() || matches!(c, ';' | '&' | '|' | '`' | '$' | '(' | ')' | '<' | '>')
    })
}

fn format_command(verb: &str, args: &[&str]) -> String {
    if args.is_empty() {
        return verb.to_string();
    }
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(verb.to_string());
    for &arg in args {
        parts.push(format_arg(arg));
    }
    parts.join(" ")
}

/// Quote any argument that contains characters outside the safe POSIX bare-token allowlist
/// (F-53: quotes `~`, `*`, `?`, `#`, `!`, `{`, `}`, `[`, `]`, whitespace, and shell metachars).
fn format_arg(arg: &str) -> String {
    let safe = !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '-' | '.' | '/' | ':' | '=' | '@' | '+' | ',')
        });
    if safe {
        return arg.to_string();
    }
    let escaped = arg.replace('\'', "'\\''");
    format!("'{escaped}'")
}
