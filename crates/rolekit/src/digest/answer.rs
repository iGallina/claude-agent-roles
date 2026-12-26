//! What an answer of the digest holder closes: the item of the answered ask, the items of the same
//! task from the same sender, and the items it names. `--keep-open` closes only the named ones.
use super::{Config, store, wire};
use crate::error::Res;
use crate::ledger::refuse;
use crate::ledger::verbs::Msg;
use rusqlite::Connection;
use std::path::Path;

/// The closing flags of `answer`.
#[derive(Debug, Default)]
pub struct Closing {
    pub ids: Vec<String>,
    pub keep_open: bool,
}

impl Closing {
    fn asked(&self) -> bool {
        self.keep_open || !self.ids.is_empty()
    }
}

/// Before the answer leaves. The flags are the digest holder's, on a row another role sent; an
/// unknown item id refuses the whole answer. Returns the config when this answer closes things.
pub fn check(
    conn: &Connection,
    home: &Path,
    caller: &str,
    ask: &Msg,
    closing: &Closing,
) -> Res<Option<Config>> {
    // A file that does not load says nothing of the digest role: only a closing flag needs it.
    let config = match wire::load(home) {
        Ok(config) => config,
        Err(e) if closing.asked() => return Err(e),
        Err(e) => {
            eprintln!("ALARM digest-config {}", e.msg);
            None
        }
    };
    let config = config.filter(|c| c.role.as_deref() == Some(caller) && ask.from_role != caller);
    let Some(config) = config else {
        if closing.asked() {
            return Err(refuse(
                "VRB-1",
                "--closes and --keep-open are for the holder of the digest role, on a row of another role",
            ));
        }
        return Ok(None);
    };
    if !closing.ids.is_empty() {
        let open = store::open_ids(conn, &config)?;
        let unknown: Vec<&str> = closing
            .ids
            .iter()
            .filter(|id| !open.contains(id))
            .map(String::as_str)
            .collect();
        if !unknown.is_empty() {
            return Err(refuse(
                "VRB-1",
                format!("no open digest item: {}", unknown.join(", ")),
            ));
        }
    }
    Ok(Some(config))
}

/// After the answer is queued. Returns a line for each ask it left open.
pub fn close(
    conn: &Connection,
    config: &Config,
    ask: &Msg,
    closing: &Closing,
    now: f64,
) -> Res<Vec<String>> {
    store::update(conn, config, |engine| {
        let mut left = Vec::new();
        if !closing.ids.is_empty() {
            engine.close(&closing.ids)?;
        }
        if !closing.keep_open {
            let row = ask.id.to_string();
            // A row the job never stored has no item.
            if engine.row(&row).is_some() {
                left.extend(engine.close_by_row(&row, now)?.left_open);
            }
            left.extend(
                engine
                    .close_by_key(&ask.from_role, "answer", ask.task.as_deref(), false)
                    .left_open,
            );
        }
        left.sort();
        left.dedup();
        Ok(left
            .into_iter()
            .map(|(id, ask)| format!("left open {id}: {ask}"))
            .collect())
    })
}
