//! Rendering: one line for each item, the digest sections and the full list.
use super::Config;
use super::engine::Engine;

/// What an item says, derived from its rows.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub id: String,
    pub kind: String,
    pub project: String,
    pub title: String,
    /// The newest ask.
    pub action: String,
    pub link: String,
    pub pr: Option<(String, u64)>,
    /// The asks and links no digest has printed.
    pub asks: Vec<(String, String)>,
    pub message_ids: Vec<String>,
    pub closed: bool,
}

impl View {
    /// The asks not told yet; the newest ask when there is none.
    pub fn told_asks(&self) -> Vec<(String, String)> {
        let asks: Vec<(String, String)> = self
            .asks
            .iter()
            .filter(|a| !a.0.is_empty())
            .cloned()
            .collect();
        if asks.is_empty() {
            return vec![(self.action.clone(), self.link.clone())];
        }
        asks
    }
}

fn unique<T: PartialEq>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut out = Vec::new();
    for x in items {
        if !out.contains(&x) {
            out.push(x);
        }
    }
    out
}

/// One line. `ask` `None`: every ask not told yet, each with its link; else the given ask followed
/// by every link of the members.
pub fn line(members: &[&View], title: &str, ask: Option<&str>) -> String {
    let told = || members.iter().flat_map(|m| m.told_asks());
    let (ask, links) = match ask {
        Some(a) => (a.to_string(), told().map(|x| x.1).collect()),
        None => {
            let uniq = unique(told());
            if let [(a, link)] = uniq.as_slice() {
                (a.clone(), vec![link.clone()])
            } else {
                let joined: Vec<String> = uniq
                    .iter()
                    .map(|(a, link)| match link.is_empty() {
                        true => a.clone(),
                        false => format!("{a} \u{b7} {link}"),
                    })
                    .collect();
                (joined.join("; "), Vec::new())
            }
        }
    };
    let links = unique(links.into_iter().filter(|l| !l.is_empty()));
    let tail: String = links.iter().map(|l| format!(" \u{b7} {l}")).collect();
    let ids: Vec<&str> = members.iter().map(|m| m.id.as_str()).collect();
    let projects = unique(members.iter().map(|m| m.project.as_str())).join(", ");
    let kinds = unique(members.iter().map(|m| m.kind.as_str())).join(" ");
    let tag = match members.iter().all(|m| m.closed) {
        true => format!("closed \u{b7} {kinds}"),
        false => kinds,
    };
    // `answer` takes a row id, and only an ask row takes an answer.
    let asked: Vec<&str> = members
        .iter()
        .filter(|m| m.kind == "ask")
        .flat_map(|m| m.message_ids.iter().map(String::as_str))
        .collect();
    let rows = match asked.is_empty() {
        true => String::new(),
        false => format!(" \u{b7} rows {}", asked.join(", ")),
    };
    format!(
        "- [{tag}] {title} ({projects}) \u{2192} {ask}{tail}{rows} \u{b7} id {}",
        ids.join(" ")
    )
}

pub fn review_line(v: &View) -> String {
    let link = match v.link.is_empty() {
        true => String::new(),
        false => format!(" \u{b7} {}", v.link),
    };
    format!(
        "- [{}] {} ({}) \u{2192} {}{link} \u{b7} id {}",
        v.kind, v.title, v.project, v.action, v.id
    )
}

/// The whole digest. `lines` carry `true` for a fast item.
pub fn digest(
    config: &Config,
    count: usize,
    second: &[String],
    lines: &[(bool, String)],
    review: &[String],
) -> String {
    let mut parts = vec![format!(
        "{}: {count} item(s). Full list: {}",
        config.name, config.list_path
    )];
    let mut section = |head: String, body: Vec<&String>| {
        if !body.is_empty() {
            parts.push(head);
            parts.extend(body.into_iter().cloned());
        }
    };
    section(
        format!(
            "Second call (no answer {} min after the first):",
            config.second_call_min
        ),
        second.iter().collect(),
    );
    let pick = |fast: bool| lines.iter().filter(|l| l.0 == fast).map(|l| &l.1).collect();
    section("Now:".into(), pick(true));
    section("Digest:".into(), pick(false));
    section(
        format!("Review (no change for {}+ days):", config.stale_days),
        review.iter().collect(),
    );
    parts.join("\n") + "\n"
}

/// The full list: open items by class, then by project.
pub fn current(engine: &Engine) -> String {
    const CLASSES: [(&str, &[&str]); 3] = [
        ("Owner acts", &["decision", "urgent"]),
        (
            "Blocks a delivery",
            &[
                "blocked",
                "error",
                "ask",
                "escalate",
                "alarm",
                "stopped-no-report",
            ],
        ),
        ("Info", &["report", "notification", "answer", "delegate"]),
    ];
    let open: Vec<View> = engine
        .state
        .items
        .iter()
        .filter(|i| !i.closed)
        .map(|i| engine.view(i))
        .collect();
    let of = |kinds: &[&str]| -> Vec<&View> {
        open.iter()
            .filter(|v| kinds.contains(&v.kind.as_str()))
            .collect()
    };
    let counts: Vec<String> = CLASSES
        .iter()
        .map(|(title, kinds)| format!("{} {}", title.to_lowercase(), of(kinds).len()))
        .collect();
    let mut out = vec![
        "# current list".to_string(),
        String::new(),
        format!("{} open ({})", open.len(), counts.join(", ")),
    ];
    for (title, kinds) in CLASSES {
        let rows = of(kinds);
        if rows.is_empty() {
            continue;
        }
        out.extend([String::new(), format!("## {title}")]);
        let mut projects = unique(rows.iter().map(|v| v.project.as_str()));
        projects.sort_unstable();
        for project in projects {
            out.extend([String::new(), format!("### {project}")]);
            for v in rows.iter().filter(|v| v.project == project) {
                let mut row = format!("- {}: {}", v.title, v.action);
                for (sep, part) in [(" \u{2192} ", &v.action), (" \u{b7} ", &v.link)] {
                    if !part.is_empty() {
                        row = row + sep + part;
                    }
                }
                out.push(row);
            }
        }
    }
    out.join("\n") + "\n"
}
