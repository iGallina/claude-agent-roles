//! Pure text pieces of a line: title, ask and link. Whitespace and line breaks are split as the
//! reference implementation (Python) splits them, so both render the same text.
use std::collections::BTreeMap;

pub const TITLE_MAX: usize = 80;
pub const ASK_MAX: usize = 300;

fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn is_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// Runs of whitespace become one space; the ends are trimmed.
pub fn flat(s: &str) -> String {
    s.split(is_space)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// One line of at most `n` characters; a cut line ends in an ellipsis.
pub fn cut(s: &str, n: usize) -> String {
    let s = flat(s);
    if s.chars().count() <= n {
        return s;
    }
    let head: String = s.chars().take(n - 1).collect();
    format!("{}\u{2026}", head.trim_end_matches(is_space))
}

/// The task without a trailing `(untagged)` or `(derived)`; `true` when it had one.
fn strip_guess(task: &str) -> (&str, bool) {
    let t = task.trim_end_matches(is_space);
    for tail in ["(untagged)", "(derived)"] {
        if t.len() >= tail.len()
            && t.is_char_boundary(t.len() - tail.len())
            && t[t.len() - tail.len()..].eq_ignore_ascii_case(tail)
        {
            return (t[..t.len() - tail.len()].trim_end_matches(is_space), true);
        }
    }
    (task, false)
}

/// The sender's task key, or `None`. A stored default is a guess, not a key.
pub fn norm_task(task: Option<&str>) -> Option<String> {
    let t = flat(task.unwrap_or(""));
    (!t.is_empty() && !strip_guess(&t).1).then(|| t.to_lowercase())
}

/// Title: the sender's task, else the first line. Ask: the sender's result, else the first line
/// that is not the title.
pub fn title_and_ask(text: &str, task: Option<&str>, result: Option<&str>) -> (String, String) {
    let lines: Vec<&str> = text
        .split(is_break)
        .map(|l| l.trim_matches(is_space))
        .filter(|l| !l.is_empty())
        .collect();
    let task = flat(task.unwrap_or(""));
    let mut title = cut(strip_guess(&task).0, TITLE_MAX);
    if title.is_empty() {
        title = cut(
            lines.first().copied().unwrap_or("(empty message)"),
            TITLE_MAX,
        );
    }
    if let Some(r) = result.filter(|r| !flat(r).is_empty()) {
        return (title, cut(r, ASK_MAX));
    }
    let ask = lines
        .iter()
        .find(|l| cut(l, TITLE_MAX) != title)
        .or_else(|| lines.first())
        .map_or_else(String::new, |l| cut(l, ASK_MAX));
    (title, ask)
}

/// A link and, for a pull request, `(owner/repo, number)`.
pub type Link = (String, Option<(String, u64)>);

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '-')
}

fn leading(s: &str, ok: impl Fn(char) -> bool) -> &str {
    &s[..s.find(|c| !ok(c)).unwrap_or(s.len())]
}

/// The first pull request or issue URL of the text.
fn first_url(text: &str) -> Option<Link> {
    const BASE: &str = "https://github.com/";
    text.match_indices(BASE).find_map(|(at, _)| {
        let rest = &text[at + BASE.len()..];
        let owner = leading(rest, is_name);
        let rest = rest[owner.len()..].strip_prefix('/')?;
        let repo = leading(rest, is_name);
        let rest = rest[repo.len()..].strip_prefix('/')?;
        let (kind, rest) = ["pull", "issues"]
            .iter()
            .find_map(|k| Some((*k, rest.strip_prefix(k)?.strip_prefix('/')?)))?;
        let number = leading(rest, |c| c.is_numeric());
        if owner.is_empty() || repo.is_empty() || number.is_empty() {
            return None;
        }
        let url = format!("{BASE}{owner}/{repo}/{kind}/{number}");
        let pr = (kind == "pull")
            .then(|| number.parse().ok())
            .flatten()
            .map(|n| (format!("{owner}/{repo}"), n));
        Some((url, pr))
    })
}

/// The name before a `#` in a task key: `widgets#7`, `widgets PR #7`, `widgets PR#7`.
fn name_before(head: &str) -> Option<&str> {
    let name_at_end = |s: &str| {
        let start = s
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_name(*c))
            .last()?
            .0;
        Some(start)
    };
    let mut head = head.trim_end_matches(is_space);
    if let Some(before) = head.strip_suffix("PR")
        && before.ends_with(is_space)
        && name_at_end(before.trim_end_matches(is_space)).is_some()
    {
        head = before.trim_end_matches(is_space);
    }
    let run = &head[name_at_end(head)?..];
    let mut previous: Option<char> = None;
    for (i, c) in run.char_indices() {
        if c.is_ascii_alphabetic() && previous.is_none_or(|p| matches!(p, '.' | '-')) {
            return Some(&run[i..]);
        }
        previous = Some(c);
    }
    None
}

/// The first URL in the message; else a `name#number` of the task key that `repos` resolves; else
/// the payload path.
pub fn find_link(
    text: &str,
    task: Option<&str>,
    path: &str,
    repos: &BTreeMap<String, String>,
) -> Link {
    if let Some(found) = first_url(text) {
        return found;
    }
    let task = task.unwrap_or("");
    for (at, _) in task.match_indices('#') {
        let number = leading(&task[at + 1..], |c| c.is_numeric());
        let Some(slug) = name_before(&task[..at]).and_then(|n| repos.get(&n.to_lowercase())) else {
            continue;
        };
        let Ok(n) = number.parse::<u64>() else {
            continue;
        };
        return (
            format!("https://github.com/{slug}/pull/{number}"),
            Some((slug.clone(), n)),
        );
    }
    (path.to_string(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_reference_resolves_in_every_written_form() {
        let repos = BTreeMap::from([("widgets".into(), "example-org/widgets".into())]);
        for task in [
            "widgets#7",
            "Widgets PR #7",
            "widgets PR#7",
            "fix widgets #7",
            "x.widgets#7",
        ] {
            let (link, pr) = find_link("", Some(task), "/p", &repos);
            let expected = if task == "x.widgets#7" {
                "/p"
            } else {
                "https://github.com/example-org/widgets/pull/7"
            };
            assert_eq!(link, expected, "{task}");
            assert_eq!(pr.is_some(), expected != "/p");
        }
    }

    #[test]
    fn cut_counts_characters_and_trims_before_the_ellipsis() {
        assert_eq!(cut("ab  cd\u{a0}ef", 20), "ab cd ef");
        assert_eq!(cut("abcd efgh", 6), "abcd\u{2026}");
        assert_eq!(norm_task(Some("Job  A (derived) ")), None);
        assert_eq!(norm_task(Some("Job  A")), Some("job a".into()));
    }
}
