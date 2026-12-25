//! Shared vectors with invented names. Each was run through the reference implementation of the
//! rules; `expected` is what it delivered. The same delivery here means the same time and text.
use rolekit::digest::replay::{self, Timeline};
use serde_json::Value;

/// Item ids differ between implementations: rename them in order of first appearance.
fn renamed(texts: &[String]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    texts
        .iter()
        .map(|t| {
            let mut out = t.clone();
            let found: Vec<String> = t
                .match_indices("c-")
                .filter_map(|(i, _)| t.get(i..i + 12))
                .filter(|s| s[2..].chars().all(|c| c.is_ascii_hexdigit()))
                .map(String::from)
                .collect();
            for id in found {
                if !ids.contains(&id) {
                    ids.push(id.clone());
                }
                let n = ids.iter().position(|x| *x == id).unwrap() + 1;
                out = out.replace(&id, &format!("item-{n}"));
            }
            out
        })
        .collect()
}

fn check(name: &str) {
    let path = format!(
        "{}/tests/vectors/digest/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&path).unwrap();
    let doc: Value = serde_json::from_str(&text).unwrap();
    let timeline: Timeline = serde_json::from_str(&text).unwrap();
    let out = replay::run(timeline);
    let got = renamed(&out.sends.iter().map(|s| s.text.clone()).collect::<Vec<_>>());
    let want = doc["expected"].as_array().unwrap();
    for (i, w) in want.iter().enumerate() {
        assert_eq!(
            got.get(i).map(String::as_str),
            w["text"].as_str(),
            "{name} delivery {i}"
        );
        assert_eq!(
            out.sends[i].at,
            w["at"].as_f64().unwrap(),
            "{name} delivery {i} time"
        );
    }
    assert_eq!(got.len(), want.len(), "{name}: {got:?}");
}

#[test]
fn timing() {
    check("timing");
}
#[test]
fn second_call() {
    check("second-call");
}
#[test]
fn closing() {
    check("closing");
}
#[test]
fn pull_request() {
    check("pull-request");
}
#[test]
fn review() {
    check("review");
}
#[test]
fn model() {
    check("model");
}
