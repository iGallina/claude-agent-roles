//! The entry point with a store: state in `digest_state`, the model called before any lock, and a
//! heartbeat that moves only when a tick is good. Text is read from the payload files.
use super::engine::Meta;
use super::item::Body;
use super::item::Flight;
use super::render;
use super::watch::{self, Health};
use super::wire;
use super::{Config, Engine, Host, Model, Msg, Pre, Route, SendError, State};
use crate::error::{ERR, Fail, Res};
use crate::ledger::db;
use crate::ledger::wake::TABLE_FILE;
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

/// Set by the fallback when it raised the alarm of a corrupt state: it writes nothing to the
/// database, so the tick learns it from this file.
fn marker(conn: &Connection) -> Option<PathBuf> {
    Some(home(conn)?.join("digest/corrupt-alarmed"))
}

fn save(conn: &Connection, state: &State) -> Res<()> {
    let json = serde_json::to_string(state).map_err(|e| fail(format!("digest state: {e}")))?;
    conn.execute(
        "INSERT INTO digest_state (id, json) VALUES (1, ?1)
         ON CONFLICT(id) DO UPDATE SET json = excluded.json, corrupt_alarm = 0",
        [json],
    )
    .map_err(db)?;
    if let Some(at) = marker(conn) {
        let _ = std::fs::remove_file(at); // a state that parses ends the corrupt episode
    }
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
    let mut config = config.clone();
    // The holder reads the list from another directory, so the digest names the whole path.
    if let Some(home) = home(conn) {
        config.list_path = home.join(&config.list_path).display().to_string();
    }
    // One timing table: the home `wake-table.json` of the ledger, when there is one.
    if config.timing.is_none()
        && let Some(home) = home(conn)
    {
        config.timing = std::fs::read_to_string(home.join(TABLE_FILE))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
    }
    let mut engine = Engine::new(config);
    for row in &state.rows {
        let text = match row.path.as_str() {
            "" => envelope(row),
            // Payloads are raw bytes: one bad byte must not lose the text.
            path => std::fs::read(path)
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default(),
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

/// Writes the list that every digest names, under the directory of the database. The write lock
/// keeps two writers apart.
fn publish(conn: &Connection, engine: &Engine) -> std::io::Result<()> {
    let Some(home) = home(conn) else {
        return Ok(());
    };
    let at = home.join(&engine.config.list_path);
    std::fs::create_dir_all(at.parent().unwrap_or(&home))?;
    let new = at.with_extension("new");
    std::fs::write(&new, render::current(engine))?;
    std::fs::rename(new, at)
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
        // A list that cannot be written does not undo a close: the next tick writes it and logs.
        let _ = publish(conn, &engine);
        Ok(out)
    })
}

/// The stale-tick fallback, for a job apart from the tick. It writes nothing to the database,
/// because a hung tick may hold the write lock: its own state is the file at `health`.
pub fn fallback(
    conn: &Connection,
    config: &Config,
    health: &Path,
    unstored: &[Msg],
    now: f64,
    host: &mut dyn Host,
) -> Res<()> {
    let mut seen: Health = std::fs::read_to_string(health)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    match load(conn)? {
        Some(state) => {
            seen.corrupt = false;
            if let Some(at) = marker(conn) {
                let _ = std::fs::remove_file(at);
            }
            let mut engine = engine(conn, config, state);
            // A hung tick stores no row: they join in memory only.
            for m in unstored {
                engine.add(m.clone());
            }
            watch::fallback(&mut engine, &mut seen, now, host);
        }
        None => {
            host.log(CORRUPT_LOG);
            if !seen.corrupt && !alarmed(conn)? && host.free() {
                seen.corrupt = host.send(&corrupt_text(config), Route::Plain).is_ok();
                if let Some(at) = marker(conn).filter(|_| seen.corrupt) {
                    let write = || {
                        std::fs::create_dir_all(at.parent().unwrap_or(&at))?;
                        std::fs::write(&at, "")
                    };
                    if let Err(e) = write() {
                        host.log(&format!("digest: {}: {e}", at.display()));
                    }
                }
            }
        }
    }
    let out = serde_json::to_string(&seen).map_err(|e| fail(format!("digest health: {e}")))?;
    std::fs::write(health, out).map_err(|e| fail(format!("{}: {e}", health.display())))
}

/// Stores one row. The payload file at `m.path` holds the text; a result goes in a file of the row,
/// under the directory of the database. A row already stored is left as it is.
pub fn add(conn: &Connection, config: &Config, m: &Msg) -> Res<()> {
    add_all(conn, config, std::slice::from_ref(m))
}

/// `add` for several rows in one transaction.
pub fn add_all(conn: &Connection, config: &Config, rows: &[Msg]) -> Res<()> {
    update(conn, config, |engine| {
        for m in rows {
            if engine.row(&m.id).is_some() {
                continue;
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
        }
        Ok(())
    })
}

/// The pull requests of the open items and when each was last seen; none with a corrupt state.
pub(super) fn open_prs(conn: &Connection, config: &Config) -> Res<Vec<(String, Option<f64>)>> {
    let Some(state) = load(conn)? else {
        return Ok(Vec::new());
    };
    let engine = engine(conn, config, state);
    Ok(engine
        .open_prs()
        .into_iter()
        .map(|r| {
            let checked = engine.state.prs.get(&r).map(|p| p.checked);
            let tried = engine.state.pr_tried.get(&r).copied();
            let seen = checked.into_iter().chain(tried).reduce(f64::max);
            (r, seen)
        })
        .collect())
}

/// Whether the digest holds the row and every item with it is closed.
pub(super) fn closed_row(conn: &Connection, id: i64) -> Res<bool> {
    let id = id.to_string();
    Ok(load(conn)?.is_some_and(|s| {
        s.rows.iter().any(|r| r.id == id)
            && !s
                .items
                .iter()
                .any(|i| !i.closed && i.messages.contains(&id))
    }))
}

/// The ids of the open items, as the next tick will group them.
pub(super) fn open_ids(conn: &Connection, config: &Config) -> Res<Vec<String>> {
    let state = load(conn)?.ok_or_else(|| fail("digest state is corrupt".into()))?;
    let engine = engine(conn, config, state);
    Ok(engine.open_items().into_iter().map(|i| i.0).collect())
}

/// The stored rows; `None`: the state does not parse.
pub(super) fn stored_rows(conn: &Connection) -> Res<Option<Vec<Meta>>> {
    Ok(load(conn)?.map(|s| s.rows))
}

const CORRUPT_LOG: &str =
    "digest: the stored state is corrupt; nothing is delivered until it is fixed";

fn corrupt_text(config: &Config) -> String {
    format!(
        "ALARM: {} state is corrupt; nothing is delivered until it is fixed.\n",
        config.name
    )
}

/// The tick already raised the alarm of the corrupt state.
fn alarmed(conn: &Connection) -> Res<bool> {
    conn.query_row(
        "SELECT corrupt_alarm FROM digest_state WHERE id = 1",
        [],
        |r| r.get(0),
    )
    .map_err(db)
}

/// A state that does not parse delivers nothing and raises one alarm. Under the write lock, so two
/// ticks cannot both send it.
fn corrupt(conn: &Connection, config: &Config, host: &mut dyn Host) -> Res<()> {
    host.log(CORRUPT_LOG);
    locked(conn, || {
        if alarmed(conn)? || marker(conn).is_some_and(|at| at.exists()) || !host.free() {
            return Ok(());
        }
        if host.send(&corrupt_text(config), Route::Plain).is_ok() {
            conn.execute("UPDATE digest_state SET corrupt_alarm = 1 WHERE id = 1", [])
                .map_err(db)?;
        }
        Ok(())
    })
}

/// A send that is not settled after this long is taken for dead: longer than the 150 s limit of a
/// send.
const FLIGHT_SECONDS: f64 = 180.0;

/// The text of the reserved digest, kept for a repeat. It holds message text, so it is a file and
/// not a column (STO-4).
fn flight_file(conn: &Connection) -> Option<PathBuf> {
    Some(home(conn)?.join("digest/flight"))
}

/// Loads the state and its engine under the lock, runs `step`, saves and publishes.
fn stored<T>(
    conn: &Connection,
    config: &Config,
    host: &mut dyn Host,
    step: impl FnOnce(&mut Engine, &mut dyn Host) -> Res<T>,
) -> Res<T> {
    locked(conn, || {
        let state = load(conn)?.ok_or_else(|| fail("digest state is corrupt".into()))?;
        let mut engine = engine(conn, config, state);
        let out = step(&mut engine, host)?;
        save(conn, &engine.state)?;
        // In the transaction of the digest commit: a printed row is delivered, or neither is.
        wire::settle(conn, config, &engine.state.rows)?;
        if let Err(e) = publish(conn, &engine) {
            host.log(&format!("digest: {}: {e}", engine.config.list_path));
        }
        Ok(out)
    })
}

/// The digest to send now: the unsettled one of a dead tick, under its old id, or a new one.
fn reserve(
    conn: &Connection,
    engine: &mut Engine,
    now: f64,
    pre: Option<Pre>,
    host: &mut dyn Host,
) -> Res<Option<(Flight, String)>> {
    let file = flight_file(conn);
    if let Some(flight) = engine.state.flight.clone() {
        // Another tick is sending it, or it waits for its next try.
        if now - flight.at < FLIGHT_SECONDS || now < engine.state.send_retry_at {
            return Ok(None);
        }
        if let Some(text) = file.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) {
            if engine.config.hours.is_some_and(|h| !h.contains(now)) {
                return Ok(None);
            }
            if !host.free() {
                let news: Vec<String> = flight
                    .printed
                    .iter()
                    .filter(|p| !p.review)
                    .map(|p| p.item.clone())
                    .collect();
                engine.held_alert(now, &news, host);
                return Ok(None);
            }
            let flight = Flight {
                at: now,
                generation: wire::generation(conn, &engine.config)?,
                ..flight
            };
            engine.state.flight = Some(flight.clone());
            return Ok(Some((flight, text)));
        }
        engine.state.flight = None;
    }
    let mut out = engine.draft(now, pre, host);
    if let Some((flight, text)) = &mut out {
        flight.generation = wire::generation(conn, &engine.config)?;
        if let Some(at) = &file {
            let write = || {
                std::fs::create_dir_all(at.parent().unwrap_or(at))?;
                std::fs::write(at, text)
            };
            write().map_err(|e| fail(format!("{}: {e}", at.display())))?;
        }
        engine.state.flight = Some(flight.clone());
    }
    Ok(out)
}

/// One tick: reserve under the lock, send with no lock held, commit under the lock. The model
/// answer is fetched on a plan of the tick, before any lock; the tick then checks it against the
/// rows it finds under the lock.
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
    let due = stored(conn, config, host, |engine, host| {
        let due = reserve(conn, engine, now, pre, host)?;
        engine.beat();
        Ok(due)
    })?;
    let Some((flight, text)) = due else {
        return Ok(());
    };
    let sent = host.send_digest(&flight.id, &text, Route::Inline);
    let alarm = stored(conn, config, host, |engine, host| {
        if engine.state.flight.as_ref().map(|f| &f.id) != Some(&flight.id) {
            return Ok(None);
        }
        if !matches!(sent, Err(SendError::Unknown(_))) {
            engine.state.flight = None;
        }
        Ok(engine.settle(&flight, sent, host))
    })?;
    if let Some(alarm) = alarm
        && host.send(&alarm, Route::Plain).is_ok()
    {
        update(conn, config, |engine| {
            engine.state.send_alarm = true;
            Ok(())
        })?;
    }
    Ok(())
}
