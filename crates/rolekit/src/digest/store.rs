//! The entry point with a store: state in `digest_state`, the model called before any lock, and a
//! heartbeat that moves only when a tick is good. Text is read from the payload files.
use super::item::Body;
use super::watch::{self, Health};
use super::engine::Meta;
use super::{Config, Engine, Host, Model, Msg, Pre, Route, State};
use crate::error::{ERR, Fail, Res};
use crate::ledger::db;
use rusqlite::{Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn fail(msg: String) -> Fail {
    Fail { code: ERR, msg }
}

/// The directory of the database file, where the digest keeps its files; `None` in memory.
fn home(conn: &Connection) -> Option<PathBuf> {
    let db = conn.path().filter(|p| !p.is_empty())?;
    Path::new(db).parent().map(Path::to_path_buf)
}

/// Where the result of one row lives: by row id, because payload files are content-addressed and
/// two rows can share one.
fn sidecar(conn: &Connection, id: &str) -> Option<PathBuf> {
    let name: String = Sha256::digest(id.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Some(home(conn)?.join("digest/results").join(name))
}

/// `None`: the stored state does not parse.
fn load(conn: &Connection) -> Res<Option<State>> {
    let json: Option<String> = conn
        .query_row("SELECT json FROM digest_state WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()
        .map_err(db)?;
    Ok(match json {
        None => Some(State::default()),
        Some(j) => serde_json::from_str(&j).ok(),
    })
}

fn save(conn: &Connection, state: &State) -> Res<()> {
    let json = serde_json::to_string(state).map_err(|e| fail(format!("digest state: {e}")))?;
    conn.execute(
        "INSERT INTO digest_state (id, json) VALUES (1, ?1)
         ON CONFLICT(id) DO UPDATE SET json = excluded.json, corrupt_alarm = 0",
        [json],
    )
    .map_err(db)?;
    Ok(())
}

/// The text of a row with no payload file (a ledger `ask`): what its envelope says. The row id is
/// in both lines, so the holder can answer it whether or not a task takes the title.
fn envelope(row: &Meta) -> String {
    let kind = row.kind.as_deref().unwrap_or("report");
    format!(
        "{kind} from {}, row {id}\nno payload file, answer row {id}",
        row.from,
        id = row.id
    )
}

fn engine(conn: &Connection, config: &Config, state: State) -> Engine {
    let mut engine = Engine::new(config.clone());
    for row in &state.rows {
        let text = match row.path.as_str() {
            "" => envelope(row),
            path => std::fs::read_to_string(path).unwrap_or_default(),
        };
        let result = sidecar(conn, &row.id).and_then(|p| std::fs::read_to_string(p).ok());
        engine.bodies.insert(row.id.clone(), Body { text, result });
    }
    engine.state = state;
    engine
}

/// Runs `step` under the write lock.
fn locked<T>(conn: &Connection, step: impl FnOnce() -> Res<T>) -> Res<T> {
    conn.execute_batch("BEGIN IMMEDIATE").map_err(db)?;
    let out = step();
    let end = if out.is_ok() { "COMMIT" } else { "ROLLBACK" };
    conn.execute_batch(end).map_err(db)?;
    out
}

/// Reads the stored state, runs `change` on it and saves it, under the write lock: a close, a
/// waiting mark, a pull request state.
pub fn update<T>(
    conn: &Connection,
    config: &Config,
    change: impl FnOnce(&mut Engine) -> Res<T>,
) -> Res<T> {
    locked(conn, || {
        let state = load(conn)?.ok_or_else(|| fail("digest state is corrupt".into()))?;
        let mut engine = engine(conn, config, state);
        let out = change(&mut engine)?;
        save(conn, &engine.state)?;
        Ok(out)
    })
}

/// The stale-tick fallback, for a job apart from the tick. It takes no write lock, because a hung
/// tick may hold it: its own state is the file at `health`.
pub fn fallback(
    conn: &Connection,
    config: &Config,
    health: &Path,
    now: f64,
    host: &mut dyn Host,
) -> Res<()> {
    let Some(state) = load(conn)? else {
        return corrupt(conn, config, host);
    };
    let mut seen: Health = std::fs::read_to_string(health)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    watch::fallback(&mut engine(conn, config, state), &mut seen, now, host);
    let out = serde_json::to_string(&seen).map_err(|e| fail(format!("digest health: {e}")))?;
    std::fs::write(health, out).map_err(|e| fail(format!("{}: {e}", health.display())))
}

/// Stores one row. The payload file at `m.path` holds the text; a result goes in a file of the row,
/// under the directory of the database. A row already stored is left as it is.
pub fn add(conn: &Connection, config: &Config, m: &Msg) -> Res<()> {
    update(conn, config, |engine| {
        if engine.row(&m.id).is_some() {
            return Ok(());
        }
        if let Some(result) = &m.result {
            let at = sidecar(conn, &m.id)
                .ok_or_else(|| fail("a result needs a database file".into()))?;
            let write = || {
                std::fs::create_dir_all(at.parent().unwrap_or(&at))?;
                std::fs::write(&at, result)
            };
            write().map_err(|e| fail(format!("{}: {e}", at.display())))?;
        }
        engine.add(m.clone());
        Ok(())
    })
}

/// A state that does not parse delivers nothing and raises one alarm.
fn corrupt(conn: &Connection, config: &Config, host: &mut dyn Host) -> Res<()> {
    host.log("digest: the stored state is corrupt; nothing is delivered until it is fixed");
    let alarmed: bool = conn
        .query_row(
            "SELECT corrupt_alarm FROM digest_state WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .map_err(db)?;
    if alarmed || !host.free() {
        return Ok(());
    }
    let text = format!(
        "ALARM: {} state is corrupt; nothing is delivered until it is fixed.\n",
        config.name
    );
    if host.send(&text, Route::Plain).is_ok() {
        conn.execute("UPDATE digest_state SET corrupt_alarm = 1 WHERE id = 1", [])
            .map_err(db)?;
    }
    Ok(())
}

/// One tick. The model answer is fetched on a plan of the tick, with no lock held; the tick then
/// checks it against the rows it finds under the lock.
pub fn tick(
    conn: &Connection,
    config: &Config,
    now: f64,
    model: Option<&mut dyn Model>,
    host: &mut dyn Host,
) -> Res<()> {
    let Some(state) = load(conn)? else {
        return corrupt(conn, config, host);
    };
    let batch = model
        .is_some()
        .then(|| engine(conn, config, state).plan(now))
        .flatten()
        .filter(|_| host.free());
    let pre = match (model, batch) {
        (Some(model), Some(batch)) => Some(Pre {
            answer: model.join(&batch),
        }),
        _ => None,
    };
    locked(conn, || {
        let state = load(conn)?.ok_or_else(|| fail("digest state is corrupt".into()))?;
        let mut engine = engine(conn, config, state);
        engine.tick(now, pre, host);
        engine.beat();
        save(conn, &engine.state)
    })
}
