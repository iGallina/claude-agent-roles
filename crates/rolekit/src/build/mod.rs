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
    s.push_str(END);
    s
}

/// `protocol` with the text between the markers replaced by the roster block.
pub fn render_protocol(protocol: &str, roles: &[(String, Role)]) -> Res<String> {
    let (Some(a), Some(b)) = (protocol.find(BEGIN), protocol.find(END)) else {
        return fail(DRIFT, "PROTOCOL.md has no rolekit:roster markers");
    };
    if b < a {
        return fail(DRIFT, "PROTOCOL.md roster markers are out of order");
    }
    Ok(format!(
        "{}{}{}",
        &protocol[..a],
        roster_block(roles),
        &protocol[b + END.len()..]
    ))
}

/// Everything `build` owns under `root`: prompts and `PROTOCOL.md`.
pub fn render_all(root: &Path) -> Res<BTreeMap<String, String>> {
    let roles = load_roles(&root.join("roles"))?;
    let mut out = render_prompts(&roles);
    let p = std::fs::read_to_string(root.join("PROTOCOL.md"))
        .or_else(|e| fail(DRIFT, format!("PROTOCOL.md: {e}")))?;
    out.insert("PROTOCOL.md".into(), render_protocol(&p, &roles)?);
    Ok(out)
}

/// `rolekit build [--check] [--root DIR]`. `--check` exits 1 when a committed file is stale.
pub fn main(args: &[String]) -> Res<i32> {
    let mut check = false;
    let mut root: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--check" => check = true,
            "--root" => match it.next() {
                Some(v) => root = Some(v.into()),
                None => return fail(USAGE, "--root needs a value"),
            },
            other => return fail(USAGE, format!("rolekit build: unknown argument {other:?}")),
        }
    }
    let root = match root {
        Some(r) => r,
        None => std::env::current_dir().or_else(|e| fail(ERR, e.to_string()))?,
    };
    let rendered = render_all(&root)?;
    let mut stale = vec![];
    for (rel, text) in &rendered {
        let target = root.join(rel);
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
    Ok(OK)
}

#[cfg(test)]
mod tests;
