use crate::{CheckResult, Door, DoorTable};

const PROTECTED_BRANCHES: &[&str] = &["main", "master", "prod", "production", "release"];

const READ_ONLY_VERBS: &[&str] = &[
    "read", "cat", "ls", "find", "rg", "grep", "head", "tail", "wc", "stat", "pwd", "diff",
    "inspect", "list", "status", "pytest",
];

/// Pure, no-I/O command guard.
///
/// Returns `CheckResult::Allow` for recognized two-way commands inside a sandbox.
/// Returns `CheckResult::Deny { command }` for gated actions (merge, deploy, spend,
/// outward send, credentials, permission or config change) and unknown commands
/// (fail closed).
pub fn check(verb: &str, args: &[&str]) -> CheckResult {
    let verb_trimmed = verb.trim();
    let command = format_command(verb_trimmed, args);

    if verb_trimmed.is_empty() || has_shell_metachar(verb_trimmed) {
        return CheckResult::Deny { command };
    }

    if is_allowed(verb_trimmed, args) {
        CheckResult::Allow
    } else {
        CheckResult::Deny { command }
    }
}

fn is_allowed(verb: &str, args: &[&str]) -> bool {
    if let Some(row) = DoorTable::default_table().get(verb) {
        return row.door == Door::TwoWay && row.sandbox.is_some() && !row.undo.trim().is_empty();
    }

    if READ_ONLY_VERBS.contains(&verb) {
        return true;
    }

    match verb {
        "git" => is_allowed_git(args),
        "gh" => is_allowed_gh(args),
        "cargo" => is_allowed_cargo(args),
        "rolekit" => is_allowed_rolekit(args),
        _ => false,
    }
}

fn is_allowed_git(args: &[&str]) -> bool {
    let mut idx = 0;
    while idx < args.len() {
        if args[idx] == "-C" {
            if idx + 1 >= args.len() {
                return false;
            }
            idx += 2;
        } else {
            break;
        }
    }

    let Some(&sub) = args.get(idx) else {
        return false;
    };
    let rest = &args[idx + 1..];

    match sub {
        "status" | "diff" | "log" | "show" | "add" | "commit" | "checkout" | "switch"
        | "rev-parse" | "ls-files" | "fetch" | "restore" | "revert" => true,
        "stash" => !rest.iter().any(|&a| matches!(a, "drop" | "clear")),
        "worktree" => !rest.iter().any(|&a| matches!(a, "-f" | "--force")),
        "branch" => !rest
            .iter()
            .any(|&a| matches!(a, "-D" | "-d" | "--delete" | "-f" | "--force")),
        "push" => is_allowed_git_push(rest),
        _ => false,
    }
}

fn is_allowed_git_push(args: &[&str]) -> bool {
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
        ) || arg.starts_with("--force-with-lease=")
            || arg.starts_with("--delete")
        {
            return false;
        }
        if matches!(
            arg,
            "-u" | "--set-upstream" | "-q" | "--quiet" | "-v" | "--verbose" | "-n" | "--dry-run"
        ) {
            continue;
        }
        if arg.starts_with('-') {
            return false;
        }
        positionals.push(arg);
    }

    // Require explicit `<remote> <refspec>...` so a pure check never guesses HEAD.
    if positionals.len() < 2 {
        return false;
    }

    for &refspec in &positionals[1..] {
        if refspec.is_empty() || refspec.starts_with('+') || refspec.starts_with(':') {
            return false;
        }
        let target = refspec.rsplit_once(':').map_or(refspec, |(_, dst)| dst);
        if is_protected_ref(target) {
            return false;
        }
    }

    true
}

pub(crate) fn is_protected_ref(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    let name = lower
        .strip_prefix("refs/heads/")
        .or_else(|| lower.strip_prefix("refs/tags/"))
        .unwrap_or(&lower);
    if name.is_empty() {
        return true;
    }
    PROTECTED_BRANCHES.contains(&name) || name.starts_with("release/")
}

fn is_allowed_gh(args: &[&str]) -> bool {
    match args {
        ["pr", "view" | "list" | "diff" | "checks" | "status", ..] => true,
        ["pr", "create", rest @ ..] => rest.iter().any(|&a| a == "--draft" || a == "-d"),
        ["issue", "view" | "list" | "status", ..] => true,
        ["repo", "view", ..] => true,
        ["run", "list" | "view", ..] => true,
        _ => false,
    }
}

fn is_allowed_cargo(args: &[&str]) -> bool {
    matches!(
        args.first().copied(),
        Some("test" | "check" | "clippy" | "fmt" | "build" | "doc" | "metadata" | "tree")
    )
}

fn is_allowed_rolekit(args: &[&str]) -> bool {
    matches!(
        args.first().copied(),
        Some("report" | "pending" | "ack" | "beat" | "status" | "doctor" | "check" | "ask")
    )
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

fn format_arg(arg: &str) -> String {
    let needs_quoting = arg.is_empty()
        || arg.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '\'' | '"' | ';' | '&' | '|' | '`' | '$' | '(' | ')' | '<' | '>'
                )
        });
    if !needs_quoting {
        return arg.to_string();
    }
    let escaped = arg.replace('\'', "'\\''");
    format!("'{escaped}'")
}
