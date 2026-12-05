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
    if v == "paseo" || v.ends_with("/paseo") {
        // Skip leading global options; `--host`, `--home`, `--format`, and `-o` take a separate
        // value (`paseo --host local run ...`, `paseo agent --host local run ...`, F-43).
        let i = skip_paseo_options(args, 0);
        let a0 = args.get(i).copied().unwrap_or("");
        if matches!(a0, "create-agent" | "run" | "import") {
            return true;
        }
        if a0 == "agent" {
            let j = skip_paseo_options(args, i + 1);
            let a1 = args.get(j).copied().unwrap_or("");
            return matches!(a1, "create" | "run" | "import");
        }
        return false;
    }
    false
}

fn skip_paseo_options(args: &[&str], mut i: usize) -> usize {
    while i < args.len() && args[i].starts_with('-') {
        if args[i] == "--" {
            i += 1;
            break;
        }
        i += if matches!(args[i], "--host" | "--home" | "--format" | "-o") {
            2
        } else {
            1
        };
    }
    i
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
            } else if rest
                .iter()
                .any(|&a| a.starts_with('-') && !is_safe_fetch_flag(a))
            {
                // F-38: `--upload-pack=<cmd>` (or an abbreviation of it) runs a command; only a closed
                // list of flags keeps a fetch a read.
                "unknown"
            } else {
                "read"
            }
        }
        "add" | "commit" | "restore" | "revert" => "worktree-write",
        "checkout" | "switch" => map_git_checkout_or_switch(sub, rest),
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
        "branch" => map_git_branch(rest),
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

/// Classify `git branch` (H-12): reads and unprotected renames/copies stay `worktree-write`;
/// deletes, force-moves, and force-copies (`-M`, `-C`) are one-way. `-m`, `-c`, `--move`, and
/// `--copy` are denied when any branch operand is protected, so a session cannot rename `main`
/// away or overwrite it.
fn map_git_branch(args: &[&str]) -> &'static str {
    let mut destructive = false;
    let mut move_or_copy = false;
    let mut operands: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i];
        i += 1;
        if a == "--" {
            operands.extend_from_slice(&args[i..]);
            break;
        }
        if let Some(long) = a.strip_prefix("--") {
            match long.split('=').next().unwrap_or(long) {
                "delete" | "force" => destructive = true,
                "move" | "copy" => move_or_copy = true,
                _ => {}
            }
            continue;
        }
        if a.starts_with('-') && a.len() >= 2 {
            for ch in a[1..].chars() {
                match ch {
                    'd' | 'D' | 'f' | 'M' | 'C' => destructive = true,
                    'm' | 'c' => move_or_copy = true,
                    _ => {}
                }
            }
            continue;
        }
        operands.push(a);
    }
    if destructive {
        return "destructive-delete";
    }
    if move_or_copy && operands.iter().any(|o| is_protected_ref(o)) {
        return "destructive-delete";
    }
    "worktree-write"
}

/// Classify `git checkout` and `git switch` (G-09):
/// - Force-create/reset (`-B`, `-C`, `--force-create`) and force-discard (`-f`, `--force`,
///   `--discard-changes`) are one-way (`protected-merge` or `destructive-delete`).
/// - Creating (`-b`, `-c`, `--create`, `--orphan`) or switching directly onto a protected branch
///   is `protected-merge`.
/// - Creating or switching to an unprotected branch (including from a protected start-point such
///   as `git checkout -b feature-2 main`) and path restores (`-- <path>`) stay `worktree-write`.
fn map_git_checkout_or_switch(sub: &str, args: &[&str]) -> &'static str {
    let is_switch = sub == "switch";
    let mut i = 0;
    let mut has_double_dash = false;
    let mut track = false;
    let mut detach = false;
    let mut saw_force_create = false;
    let mut force_protected = false;
    let mut created_branch = false;
    let mut created_protected = false;
    let mut positionals: Vec<&str> = Vec::new();

    while i < args.len() {
        let a = args[i];
        i += 1;
        if a == "--" {
            has_double_dash = true;
            if is_switch {
                // H-12: `git switch -- <branch>` still names a branch; `--` only ends option
                // parsing (unlike `git checkout -- <path>`).
                positionals.extend_from_slice(&args[i..]);
            }
            break;
        }
        if a == "--force" || (is_switch && a == "--discard-changes") {
            return "destructive-delete";
        }
        if a == "--detach" {
            detach = true;
            continue;
        }
        if is_switch && a == "--force-create" {
            saw_force_create = true;
            let branch = args.get(i).copied();
            if i < args.len() {
                i += 1;
            }
            if branch.is_none_or(is_protected_ref) {
                force_protected = true;
            }
            continue;
        }
        if is_switch {
            if let Some(branch) = a.strip_prefix("--force-create=") {
                saw_force_create = true;
                if is_protected_ref(branch) {
                    force_protected = true;
                }
                continue;
            }
            if a == "--create" {
                created_branch = true;
                let branch = args.get(i).copied();
                if i < args.len() {
                    i += 1;
                }
                if branch.is_none_or(is_protected_ref) {
                    created_protected = true;
                }
                continue;
            }
            if let Some(branch) = a.strip_prefix("--create=") {
                created_branch = true;
                if is_protected_ref(branch) {
                    created_protected = true;
                }
                continue;
            }
        }
        if a == "--orphan" {
            created_branch = true;
            let branch = args.get(i).copied();
            if i < args.len() {
                i += 1;
            }
            if branch.is_none_or(is_protected_ref) {
                created_protected = true;
            }
            continue;
        }
        if let Some(branch) = a.strip_prefix("--orphan=") {
            created_branch = true;
            if is_protected_ref(branch) {
                created_protected = true;
            }
            continue;
        }
        if a == "--track" || a.starts_with("--track=") {
            track = true;
            continue;
        }
        if a == "--conflict" || (!is_switch && a == "--pathspec-from-file") {
            if i < args.len() {
                i += 1;
            }
            continue;
        }
        if a.starts_with("--") {
            continue;
        }
        if a.starts_with('-') && a.len() >= 2 {
            let rest_chars = &a[1..];
            for (pos, ch) in rest_chars.char_indices() {
                let tail = &rest_chars[pos + ch.len_utf8()..];
                match (is_switch, ch) {
                    (_, 'f') => return "destructive-delete",
                    (_, 'd') => detach = true,
                    (_, 't') => track = true,
                    (false, 'B') | (true, 'C') => {
                        saw_force_create = true;
                        let branch = if !tail.is_empty() {
                            Some(tail)
                        } else {
                            let b = args.get(i).copied();
                            if i < args.len() {
                                i += 1;
                            }
                            b
                        };
                        if branch.is_none_or(is_protected_ref) {
                            force_protected = true;
                        }
                        break;
                    }
                    (false, 'b') | (true, 'c') => {
                        created_branch = true;
                        let branch = if !tail.is_empty() {
                            Some(tail)
                        } else {
                            let b = args.get(i).copied();
                            if i < args.len() {
                                i += 1;
                            }
                            b
                        };
                        if branch.is_none_or(is_protected_ref) {
                            created_protected = true;
                        }
                        break;
                    }
                    _ => {}
                }
            }
            continue;
        }
        positionals.push(a);
    }

    if saw_force_create {
        return if force_protected {
            "protected-merge"
        } else {
            "destructive-delete"
        };
    }
    if created_protected {
        return "protected-merge";
    }
    if created_branch {
        return "worktree-write";
    }
    if !detach
        && (!has_double_dash || is_switch)
        && positionals
            .first()
            .copied()
            .is_some_and(|t| (is_switch || positionals.len() == 1) && is_protected_ref(t))
    {
        return "protected-merge";
    }
    // H-12: `-t`/`--track` makes the local branch take the remote-tracking branch's name, so
    // `git checkout -t origin/main` targets the protected branch even though `origin/main` is
    // not itself in the protected list.
    if track
        && !detach
        && positionals
            .first()
            .copied()
            .is_some_and(is_remote_tracking_protected)
    {
        return "protected-merge";
    }
    "worktree-write"
}

/// True when `raw` is a remote-tracking ref whose branch part is protected (H-12). Bare
/// `origin/main` is not a protected ref for ordinary detached checkout, so this is used only
/// after `-t`/`--track`, where the local branch inherits the remote branch name.
fn is_remote_tracking_protected(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    if is_protected_ref(&lower) {
        return true;
    }
    if let Some((remote, branch)) = lower.split_once('/') {
        if !remote.is_empty() && !branch.is_empty() {
            return is_protected_ref(branch);
        }
    }
    false
}

/// The `git fetch` flags that cannot run a command or reach another repository (F-38).
fn is_safe_fetch_flag(a: &str) -> bool {
    let name = a.split_once('=').map_or(a, |(n, _)| n);
    matches!(
        name,
        "-q" | "--quiet"
            | "-v"
            | "--verbose"
            | "-a"
            | "--append"
            | "-t"
            | "--tags"
            | "--no-tags"
            | "-n"
            | "--dry-run"
            | "--all"
            | "--unshallow"
            | "--progress"
            | "--no-progress"
            | "--depth"
            | "--deepen"
            | "--shallow-since"
            | "-j"
            | "--jobs"
    )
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
        ["pr", "create", rest @ ..] => map_gh_pr_create(rest),
        ["pr", "merge", ..] => "protected-merge",
        ["pr", "comment", ..] | ["issue", "comment", ..] => "outward-send",
        ["issue", "view" | "list" | "status", ..] => "read",
        ["repo", "view", ..] => "read",
        ["run", "list" | "view", ..] => "read",
        ["auth", ..] => "credentials",
        _ => "unknown",
    }
}

/// `gh pr create` is a draft only when `--draft` stands in flag position: a value flag takes the next
/// argument whole, so `--title --draft` sets the title and opens a real PR (F-38).
fn map_gh_pr_create(args: &[&str]) -> &'static str {
    const VALUE_LONG: &[&str] = &[
        "--title",
        "--body",
        "--body-file",
        "--base",
        "--head",
        "--assignee",
        "--label",
        "--milestone",
        "--project",
        "--reviewer",
        "--repo",
        "--template",
        "--recover",
    ];
    const VALUE_SHORT: &[char] = &['t', 'b', 'F', 'B', 'H', 'a', 'l', 'm', 'p', 'r', 'R', 'T'];
    const BOOL_FLAGS: &[&str] = &[
        "--fill",
        "-f",
        "--fill-first",
        "--fill-verbose",
        "--web",
        "-w",
        "--dry-run",
        "--no-maintainer-edit",
    ];
    let mut draft = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i];
        i += 1;
        if a == "--draft" || a == "-d" || a.eq_ignore_ascii_case("--draft=true") {
            draft = true;
        } else if a.starts_with("--draft=") || a.starts_with("-d=") || a == "--no-draft" {
            return "outward-send";
        } else if let Some((name, _)) = a.split_once('=').filter(|_| a.starts_with("--")) {
            if !VALUE_LONG.contains(&name) {
                return "outward-send";
            }
        } else if VALUE_LONG.contains(&a) {
            i += 1;
        } else if a.starts_with("--") {
            if !BOOL_FLAGS.contains(&a) {
                return "outward-send";
            }
        } else if a.starts_with('-') && a.len() >= 2 {
            let first = a[1..].chars().next().unwrap_or(' ');
            if VALUE_SHORT.contains(&first) {
                if a.len() == 2 {
                    i += 1;
                }
            } else if !BOOL_FLAGS.contains(&a) {
                return "outward-send";
            }
        } else {
            // A positional argument is not part of `gh pr create`.
            return "outward-send";
        }
    }
    if draft {
        "draft-pr"
    } else {
        "outward-send"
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
