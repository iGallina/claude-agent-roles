//! `rolekit build`: generates the role prompts (`.claude/agents/`, `paseo/`) and the roster block of
//! `PROTOCOL.md` from `roles/*.md`. Same prompt output as `scripts/build.py` (REL-5).
use crate::error::{DRIFT, ERR, OK, Res, USAGE, fail};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MODELS: [&str; 4] = [
    "claude-fable-5-2",
    "claude-opus-5-5",
    "claude-sonnet-5-5",
    "claude-haiku-5-5",
];
const THINKING: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const REQUIRED: [&str; 6] = ["name", "title", "description", "model", "thinking", "order"];
pub const BEGIN: &str = "<!-- rolekit:roster:begin -->";
pub const END: &str = "<!-- rolekit:roster:end -->";

pub struct Role {
    pub fm: BTreeMap<String, String>,
    pub body: String,
}

impl Role {
    fn f(&self, k: &str) -> &str {
        self.fm.get(k).map(String::as_str).unwrap_or("")
    }
    fn order(&self) -> u64 {
        self.f("order").parse().unwrap_or(0)
    }
}

/// Flat `key: value` front matter, then the body.
pub fn parse(text: &str, whence: &str) -> Res<Role> {
    let Some(rest) = text.strip_prefix("---\n") else {
        return fail(DRIFT, format!("{whence}: front matter must open on line 1"));
    };
    let Some((head, body)) = rest.split_once("\n---\n") else {
        return fail(DRIFT, format!("{whence}: front matter never closes"));
    };
    let mut fm = BTreeMap::new();
    for line in head.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            return fail(
                DRIFT,
                format!("{whence}: line without key: value -> {line:?}"),
            );
        };
        fm.insert(k.trim().to_string(), v.trim().to_string());
    }
    let role = Role {
        fm,
        body: body.trim_matches('\n').to_string(),
    };
    let missing: Vec<&str> = REQUIRED
        .iter()
        .copied()
        .filter(|k| role.f(k).is_empty())
        .collect();
    if !missing.is_empty() {
        return fail(DRIFT, format!("{whence}: missing {}", missing.join(", ")));
    }
    if !MODELS.contains(&role.f("model")) {
        return fail(
            DRIFT,
            format!("{whence}: model {:?} is not allowed", role.f("model")),
        );
    }
    if !THINKING.contains(&role.f("thinking")) {
        return fail(
            DRIFT,
            format!("{whence}: thinking {:?} is not allowed", role.f("thinking")),
        );
    }
    if role.f("order").parse::<u64>().is_err() {
        return fail(DRIFT, format!("{whence}: order must be a number"));
    }
    Ok(role)
}

fn join(head: &[String], body: &str, role: &str) -> String {
    format!(
        "---\n{}\n---\n<!-- Generated from roles/{role}.md by scripts/build.py. Edit the source, then run the script. -->\n\n{body}\n",
        head.join("\n")
    )
}

fn claude_code(r: &Role, name: &str) -> String {
    let mut head = vec![
        format!("name: {}", r.f("name")),
        format!("description: {}", r.f("description")),
    ];
    if !r.f("tools").is_empty() {
        head.push(format!("tools: {}", r.f("tools")));
    }
    head.push(format!("model: {}", r.f("model")));
    head.push(format!("effort: {}", r.f("thinking")));
    join(&head, &r.body, name)
}

fn paseo(r: &Role, name: &str) -> String {
    let head = vec![
        format!("name: {}", r.f("title")),
        "provider: claude".to_string(),
        format!("model: {}", r.f("model")),
        "modeId: auto".to_string(),
        format!("thinkingOptionId: {}", r.f("thinking")),
        format!("notes: {}", r.f("description")),
    ];
    join(&head, &r.body, name)
}

/// Every role read from `roles_dir`, in file-name order.
pub fn load_roles(roles_dir: &Path) -> Res<Vec<(String, Role)>> {
    let rd = std::fs::read_dir(roles_dir)
        .or_else(|e| fail(DRIFT, format!("{}: {e}", roles_dir.display())))?;
    let mut names: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".md"))
        .collect();
    names.sort();
    let mut out = vec![];
    for n in names {
        let text = std::fs::read_to_string(roles_dir.join(&n))
            .or_else(|e| fail(DRIFT, format!("roles/{n}: {e}")))?;
        let role = parse(&text, &format!("roles/{n}"))?;
        let stem = n.trim_end_matches(".md");
        if role.f("name") != stem {
            return fail(
                DRIFT,
                format!(
                    "roles/{n}: name {:?} must equal the file name",
                    role.f("name")
                ),
            );
        }
        out.push((stem.to_string(), role));
    }
    Ok(out)
}

/// `{relative output path: text}` for the role prompts.
pub fn render_prompts(roles: &[(String, Role)]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (name, r) in roles {
        out.insert(format!(".claude/agents/{name}.md"), claude_code(r, name));
        out.insert(format!("paseo/{name}.md"), paseo(r, name));
    }
    out
}

/// The generated roster block: one row per role, in `order`.
pub fn roster_block(roles: &[(String, Role)]) -> String {
    roster_block_for(roles, &[])
}

/// `roster_block`, plus one row for each name in `extra` that has no role source (a roster role
/// without a prompt, such as `owner-desk`).
pub fn roster_block_for(roles: &[(String, Role)], extra: &[String]) -> String {
    let mut rs: Vec<&(String, Role)> = roles.iter().collect();
    rs.sort_by_key(|(n, r)| (r.order(), n.clone()));
    let mut s =
        format!("{BEGIN}\n| Order | Role | Key | Model | Thinking |\n|---|---|---|---|---|\n");
    for (n, r) in rs {
        s.push_str(&format!(
            "| {} | {} | `{n}` | `{}` | `{}` |\n",
            r.order(),
            r.f("title"),
            r.f("model"),
            r.f("thinking")
        ));
    }
    for n in extra {
        s.push_str(&format!("| - | {n} | `{n}` | `-` | `-` |\n"));
    }
    s.push_str(END);
    s
}

/// `protocol` with the text between the markers replaced by the roster block.
pub fn render_protocol(protocol: &str, roles: &[(String, Role)]) -> Res<String> {
    render_protocol_for(protocol, roles, &[])
}

fn render_protocol_for(protocol: &str, roles: &[(String, Role)], extra: &[String]) -> Res<String> {
    let (Some(a), Some(b)) = (protocol.find(BEGIN), protocol.find(END)) else {
        return fail(DRIFT, "PROTOCOL.md has no rolekit:roster markers");
    };
    if b < a {
        return fail(DRIFT, "PROTOCOL.md roster markers are out of order");
    }
    Ok(format!(
        "{}{}{}",
        &protocol[..a],
        roster_block_for(roles, extra),
        &protocol[b + END.len()..]
    ))
}

/// The six role sources and `PROTOCOL.md`, embedded so a binary builds with no checkout.
const EMBEDDED: [(&str, &str); 6] = [
    (
        "account-manager",
        include_str!("../../../../roles/account-manager.md"),
    ),
    (
        "chief-of-staff",
        include_str!("../../../../roles/chief-of-staff.md"),
    ),
    (
        "personal-assistant",
        include_str!("../../../../roles/personal-assistant.md"),
    ),
    (
        "project-manager",
        include_str!("../../../../roles/project-manager.md"),
    ),
    (
        "researcher",
        include_str!("../../../../roles/researcher.md"),
    ),
    (
        "task-worker",
        include_str!("../../../../roles/task-worker.md"),
    ),
];
const EMBEDDED_PROTOCOL: &str = include_str!("../../../../PROTOCOL.md");

fn embedded_roles() -> Res<Vec<(String, Role)>> {
    EMBEDDED
        .iter()
        .map(|(n, t)| parse(t, &format!("roles/{n}.md")).map(|r| (n.to_string(), r)))
        .collect()
}

/// Everything `build` owns, from a checkout at `root`: prompts and `PROTOCOL.md`.
pub fn render_all(root: &Path) -> Res<BTreeMap<String, String>> {
    let roles = load_roles(&root.join("roles"))?;
    let p = std::fs::read_to_string(root.join("PROTOCOL.md"))
        .or_else(|e| fail(DRIFT, format!("PROTOCOL.md: {e}")))?;
    render_from(&roles, &p)
}

/// The same output from the sources embedded in this binary.
pub fn render_embedded() -> Res<BTreeMap<String, String>> {
    render_from(&embedded_roles()?, EMBEDDED_PROTOCOL)
}

fn render_from(roles: &[(String, Role)], protocol: &str) -> Res<BTreeMap<String, String>> {
    render_from_roster(roles, protocol, None)
}

/// With a roster, only its roles get a prompt and a row; a roster role with no source gets a row.
fn render_from_roster(
    roles: &[(String, Role)],
    protocol: &str,
    roster: Option<&[String]>,
) -> Res<BTreeMap<String, String>> {
    let (kept, extra): (Vec<(String, Role)>, Vec<String>) = match roster {
        None => (
            roles
                .iter()
                .map(|(n, r)| (n.clone(), clone_role(r)))
                .collect(),
            vec![],
        ),
        Some(names) => (
            roles
                .iter()
                .filter(|(n, _)| names.contains(n))
                .map(|(n, r)| (n.clone(), clone_role(r)))
                .collect(),
            names
                .iter()
                .filter(|n| !roles.iter().any(|(m, _)| m == *n))
                .cloned()
                .collect(),
        ),
    };
    let mut out = render_prompts(&kept);
    out.insert(
        "PROTOCOL.md".into(),
        render_protocol_for(protocol, &kept, &extra)?,
    );
    Ok(out)
}

fn clone_role(r: &Role) -> Role {
    Role {
        fm: r.fm.clone(),
        body: r.body.clone(),
    }
}

/// The role names of a roster file (`{"roles": {<name>: ...}}`), sorted.
fn roster_names(path: &Path) -> Res<Vec<String>> {
    let text = std::fs::read_to_string(path)
        .or_else(|e| fail(DRIFT, format!("{}: {e}", path.display())))?;
    let v: serde_json::Value =
        serde_json::from_str(&text).or_else(|e| fail(DRIFT, format!("{}: {e}", path.display())))?;
    match v.get("roles").and_then(|r| r.as_object()) {
        Some(m) => Ok(m.keys().cloned().collect()),
        None => fail(DRIFT, format!("{}: no \"roles\" object", path.display())),
    }
}

/// A file `build` may replace: it is absent, or it carries a generated-file note.
fn is_generated(rel: &str, text: &str) -> bool {
    if rel == "PROTOCOL.md" {
        text.contains(BEGIN)
    } else {
        text.contains("Generated from roles/")
    }
}

/// `rolekit build [--check] [--root DIR] [--out DIR] [--roster FILE]`. Sources: `--root`, else `./roles` when it
/// exists, else the copy embedded in the binary. Output goes to `--out`, else the source checkout
/// (else the current directory). `--check` exits 1 when a file there is stale.
pub fn main(args: &[String]) -> Res<i32> {
    let mut check = false;
    let (mut root, mut out, mut roster): (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>) =
        (None, None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let slot = match a.as_str() {
            "--check" => {
                check = true;
                continue;
            }
            "--root" => &mut root,
            "--out" => &mut out,
            "--roster" => &mut roster,
            other => return fail(USAGE, format!("rolekit build: unknown argument {other:?}")),
        };
        match it.next() {
            Some(v) => *slot = Some(v.into()),
            None => return fail(USAGE, format!("{a} needs a value")),
        }
    }
    let cwd = std::env::current_dir().or_else(|e| fail(ERR, e.to_string()))?;
    let names = roster.as_deref().map(roster_names).transpose()?;
    let from_checkout = |r: &Path| -> Res<BTreeMap<String, String>> {
        let roles = load_roles(&r.join("roles"))?;
        let p = std::fs::read_to_string(r.join("PROTOCOL.md"))
            .or_else(|e| fail(DRIFT, format!("PROTOCOL.md: {e}")))?;
        render_from_roster(&roles, &p, names.as_deref())
    };
    let (rendered, source) = match root {
        Some(r) => (from_checkout(&r)?, Some(r)),
        None if cwd.join("roles").is_dir() => (from_checkout(&cwd)?, Some(cwd.clone())),
        None => (
            render_from_roster(&embedded_roles()?, EMBEDDED_PROTOCOL, names.as_deref())?,
            None,
        ),
    };
    // GEN-1: the embedded sources go only where `--out` says, never into the current directory.
    let Some(dest) = out.or(source) else {
        return crate::error::refuse_why(
            "GEN-1",
            "build has no roles/ directory here and no --out",
            "rolekit build --out <dir>",
        );
    };
    let mut stale = vec![];
    for (rel, text) in &rendered {
        if let Ok(old) = std::fs::read_to_string(dest.join(rel))
            && old != *text
            && !is_generated(rel, &old)
        {
            return crate::error::refuse_why(
                "GEN-1",
                format!(
                    "{} exists and has no generated-file note",
                    dest.join(rel).display()
                ),
                "rolekit build --out <an empty directory>",
            );
        }
    }
    for (rel, text) in &rendered {
        let target = dest.join(rel);
        if std::fs::read_to_string(&target).ok().as_deref() == Some(text) {
            continue;
        }
        stale.push(rel.clone());
        if !check {
            if let Some(dir) = target.parent() {
                std::fs::create_dir_all(dir).or_else(|e| fail(ERR, e.to_string()))?;
            }
            std::fs::write(&target, text).or_else(|e| fail(ERR, e.to_string()))?;
        }
    }
    if check {
        for rel in &stale {
            eprintln!("stale: {rel}");
        }
        return Ok(if stale.is_empty() { OK } else { ERR });
    }
    println!(
        "wrote {} file(s), {} unchanged",
        stale.len(),
        rendered.len() - stale.len()
    );
    if let Some(n) = &names {
        println!("roster: {} role(s): {}", n.len(), n.join(" "));
    }
    Ok(OK)
}

/// `rolekit init --preset FILE [...]`: the preset is checked as a roster, `init` runs on the other
/// arguments, then the preset becomes `<home>/roster.json`. `None` when `--preset` is absent.
pub fn init_preset(
    home: &Path,
    rest: &[String],
    init: impl FnOnce(&[String]) -> Res<i32>,
) -> Res<Option<i32>> {
    let Some(i) = rest.iter().position(|a| a == "--preset") else {
        return Ok(None);
    };
    let Some(file) = rest.get(i + 1) else {
        return fail(USAGE, "--preset needs a file");
    };
    let text =
        std::fs::read_to_string(file).or_else(|e| fail(USAGE, format!("preset {file}: {e}")))?;
    serde_json::from_str::<crate::state::Roster>(&text)
        .or_else(|e| fail(DRIFT, format!("preset {file} is not a roster: {e}")))?;
    let mut left = rest.to_vec();
    left.drain(i..=i + 1);
    let code = init(&left)?;
    std::fs::write(home.join("roster.json"), text)
        .or_else(|e| fail(ERR, format!("roster.json: {e}")))?;
    Ok(Some(code))
}

#[cfg(test)]
mod tests;
