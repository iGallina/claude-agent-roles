//! A small rig for the digest tests: invented messages, a fake clock and a fake host.
#![allow(dead_code)]
use rolekit::digest::{Alert, Config, Engine, Host, Msg, Pre, Route};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Fake {
    pub busy: bool,
    pub fail_send: bool,
    pub no_holder: bool,
    pub sends: Vec<(String, Route)>,
    pub alerts: Vec<Alert>,
    pub log: Vec<String>,
}

impl Host for Fake {
    fn free(&mut self) -> bool {
        !self.busy
    }
    fn has_holder(&mut self) -> bool {
        !self.no_holder
    }
    fn send(&mut self, text: &str, route: Route) -> Result<(), String> {
        if self.no_holder || (self.fail_send && route == Route::Inline) {
            return Err("adapter down".into());
        }
        self.sends.push((text.to_string(), route));
        Ok(())
    }
    fn alert(&mut self, alert: &Alert) -> bool {
        self.alerts.push(alert.clone());
        true
    }
    fn log(&mut self, line: &str) {
        self.log.push(line.to_string());
    }
}

pub struct Rig {
    pub engine: Engine,
    pub host: Fake,
    pub now: f64,
    n: usize,
}

pub const T0: f64 = 1_700_000_000.0;
pub const MIN: f64 = 60.0;

pub fn msg(id: &str, at: f64, scope: &str, task: Option<&str>, kind: &str, text: &str) -> Msg {
    Msg {
        id: id.into(),
        at,
        from: "worker-a".into(),
        scope: scope.into(),
        task: task.map(Into::into),
        kind: Some(kind.into()),
        result: None,
        text: text.into(),
        path: format!("/store/payloads/{id}.md"),
    }
}

impl Rig {
    pub fn new() -> Rig {
        let config = Config {
            repos: BTreeMap::from([("widgets".to_string(), "example-org/widgets".to_string())]),
            ..Config::default()
        };
        Rig {
            engine: Engine::new(config),
            host: Fake::default(),
            now: T0,
            n: 0,
        }
    }

    pub fn add(&mut self, task: Option<&str>, kind: &str, text: &str) -> String {
        self.n += 1;
        let id = format!("m{}", self.n);
        self.engine
            .add(msg(&id, self.now, "alpha", task, kind, text));
        id
    }

    /// One tick at `now`; returns the digests it sent.
    pub fn tick(&mut self) -> Vec<String> {
        let before = self.host.sends.len();
        self.engine.tick(self.now, None, &mut self.host);
        self.host.sends[before..]
            .iter()
            .map(|s| s.0.clone())
            .collect()
    }

    pub fn tick_with(&mut self, pre: Pre) -> Vec<String> {
        let before = self.host.sends.len();
        self.engine.tick(self.now, Some(pre), &mut self.host);
        self.host.sends[before..]
            .iter()
            .map(|s| s.0.clone())
            .collect()
    }

    pub fn after(&mut self, minutes: f64) -> Vec<String> {
        self.now += minutes * MIN;
        self.tick()
    }

    /// The id of the only item whose line names `needle`.
    pub fn item_of(&self, digest: &str) -> String {
        digest
            .lines()
            .find_map(|l| l.split(" \u{b7} id ").nth(1))
            .expect("a line with an id")
            .to_string()
    }
}
