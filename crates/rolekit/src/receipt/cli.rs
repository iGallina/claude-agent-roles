//! Offline outward commands backed by the receipt table and a fake-mail channel.

use super::{Probe, SendChannel, payload_hash};
use crate::clock;
use crate::error::{ERR, NONE, OK, Res, USAGE, fail};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

struct ReceiptRow {
    id: i64,
    scope: String,
    channel: String,
    source_revision: String,
    payload_hash: String,
    payload_path: String,
    status: String,
    alarmed: bool,
}

fn db_error(error: rusqlite::Error) -> crate::error::Fail {
    crate::error::Fail {
        code: ERR,
        msg: format!("outward receipt store: {error}"),
    }
}

fn parse(rest: &[String], allowed: &[&str]) -> Res<BTreeMap<String, String>> {
    let mut flags = BTreeMap::new();
    let mut args = rest.iter();
    while let Some(flag) = args.next() {
        if !allowed.contains(&flag.as_str()) {
            return fail(USAGE, format!("unknown outward option {flag}"));
        }
        let Some(value) = args.next() else {
            return fail(USAGE, format!("{flag} needs a value"));
        };
        if flags.insert(flag.clone(), value.clone()).is_some() {
            return fail(USAGE, format!("{flag} was given more than once"));
        }
    }
    Ok(flags)
}

fn need<'a>(flags: &'a BTreeMap<String, String>, name: &str) -> Res<&'a str> {
    flags
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| crate::error::Fail {
            code: USAGE,
            msg: format!("missing {name}"),
        })
}

fn row(conn: &Connection, id: &str) -> Res<ReceiptRow> {
    let id = id.parse::<i64>().map_err(|_| crate::error::Fail {
        code: USAGE,
        msg: "outward id must be an integer".into(),
    })?;
    conn.query_row(
        "SELECT id, scope, channel, source_revision, payload_hash, payload_path, status, alarmed FROM outward_receipts WHERE id=?1",
        [id],
        |r| Ok(ReceiptRow {
            id: r.get(0)?, scope: r.get(1)?, channel: r.get(2)?, source_revision: r.get(3)?,
            payload_hash: r.get(4)?, payload_path: r.get(5)?, status: r.get(6)?, alarmed: r.get::<_, i64>(7)? != 0,
        }),
    ).optional().map_err(db_error)?.ok_or_else(|| crate::error::Fail { code: NONE, msg: format!("unknown outward receipt {id}") })
}

fn scope_dir(home: &Path, scope: &str) -> PathBuf {
    let encoded = scope
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    home.join("payloads").join("outward").join(encoded)
}

fn payload(home: &Path, receipt: &ReceiptRow) -> Res<String> {
    let path = home.join(&receipt.payload_path);
    let text = fs::read_to_string(&path).map_err(|e| crate::error::Fail {
        code: ERR,
        msg: format!("outward payload unreadable: {e}"),
    })?;
    if payload_hash(&text) != receipt.payload_hash {
        return fail(ERR, "outward payload hash changed after approval");
    }
    Ok(text)
}

fn enqueue(conn: &Connection, home: &Path, flags: &BTreeMap<String, String>) -> Res<i32> {
    let scope = need(flags, "--scope")?;
    let channel = need(flags, "--channel")?;
    let revision = need(flags, "--source-rev")?;
    let source = Path::new(need(flags, "--payload")?);
    if scope.trim().is_empty() {
        return fail(USAGE, "--scope cannot be empty");
    }
    if channel != "fake-mail" {
        return fail(NONE, "OUT-3 fake channel supports fake-mail only");
    }
    let source = source.canonicalize().map_err(|e| crate::error::Fail {
        code: ERR,
        msg: format!("--payload unreadable: {e}"),
    })?;
    let canonical_home = home.canonicalize().map_err(|e| crate::error::Fail {
        code: ERR,
        msg: format!("ROLEKIT_HOME unreadable: {e}"),
    })?;
    if !source.starts_with(&canonical_home) {
        return fail(NONE, "outward payload source must be inside ROLEKIT_HOME");
    }
    let text = fs::read_to_string(&source).map_err(|e| crate::error::Fail {
        code: ERR,
        msg: format!("--payload unreadable: {e}"),
    })?;
    let hash = payload_hash(&text);
    let tx = conn.unchecked_transaction().map_err(db_error)?;
    tx.execute("INSERT INTO outward_receipts (scope, channel, source_revision, payload_hash, payload_path, status, created_at) VALUES (?1,?2,?3,?4,'','pending_approval',?5)", params![scope, channel, revision, hash, clock::now()?]).map_err(db_error)?;
    let id = tx.last_insert_rowid();
    let dir = scope_dir(home, scope);
    fs::create_dir_all(&dir).map_err(|e| crate::error::Fail {
        code: ERR,
        msg: format!("outward scope directory: {e}"),
    })?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|e| {
        crate::error::Fail {
            code: ERR,
            msg: format!("outward scope directory mode: {e}"),
        }
    })?;
    let relative = PathBuf::from("payloads")
        .join("outward")
        .join(dir.file_name().expect("scope directory name"))
        .join(format!("{id}.txt"));
    let destination = home.join(&relative);
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&destination)
        .map_err(|e| crate::error::Fail {
            code: ERR,
            msg: format!("outward payload create: {e}"),
        })?;
    file.write_all(text.as_bytes())
        .map_err(|e| crate::error::Fail {
            code: ERR,
            msg: format!("outward payload write: {e}"),
        })?;
    file.sync_all().map_err(|e| crate::error::Fail {
        code: ERR,
        msg: format!("outward payload sync: {e}"),
    })?;
    tx.execute(
        "UPDATE outward_receipts SET payload_path=?1 WHERE id=?2",
        params![relative.to_string_lossy(), id],
    )
    .map_err(db_error)?;
    tx.commit().map_err(db_error)?;
    println!("{id}");
    Ok(OK)
}

fn approve(conn: &Connection, flags: &BTreeMap<String, String>) -> Res<i32> {
    let receipt = row(conn, need(flags, "--id")?)?;
    let revision = need(flags, "--source-rev")?;
    if receipt.status != "pending_approval" || receipt.source_revision != revision {
        return fail(
            NONE,
            format!(
                "OUT-1 receipt {} requires approval for source revision {}",
                receipt.id, receipt.source_revision
            ),
        );
    }
    conn.execute(
        "UPDATE outward_receipts SET status='approved' WHERE id=?1 AND status='pending_approval'",
        [receipt.id],
    )
    .map_err(db_error)?;
    println!("approved {}", receipt.id);
    Ok(OK)
}

fn update_revision(conn: &Connection, flags: &BTreeMap<String, String>) -> Res<i32> {
    let receipt = row(conn, need(flags, "--id")?)?;
    if matches!(receipt.status.as_str(), "sent" | "uncertain") {
        return fail(
            NONE,
            format!(
                "OUT-1 receipt {} cannot change revision from {}",
                receipt.status, receipt.id
            ),
        );
    }
    let revision = need(flags, "--source-rev")?;
    conn.execute("UPDATE outward_receipts SET source_revision=?1,status='pending_approval',readback=NULL WHERE id=?2", params![revision, receipt.id]).map_err(db_error)?;
    println!("pending_approval {}", receipt.id);
    Ok(OK)
}

#[derive(Default)]
struct FakeMail;
impl SendChannel for FakeMail {
    fn send(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
}
struct FakeMailProbe {
    behavior: String,
}
impl Probe for FakeMailProbe {
    fn read_back(&mut self, _: &str) -> Result<Option<String>, String> {
        match self.behavior.as_str() {
            "timeout" => Err("probe timed out".into()),
            _ => Ok(None),
        }
    }
}

fn send(conn: &Connection, home: &Path, flags: &BTreeMap<String, String>) -> Res<i32> {
    let receipt = row(conn, need(flags, "--id")?)?;
    if receipt.status != "approved" {
        return fail(
            NONE,
            format!("OUT-1 receipt {} is not approved", receipt.id),
        );
    }
    let text = payload(home, &receipt)?;
    let behavior = flags
        .get("--probe")
        .map(String::as_str)
        .unwrap_or("pending");
    if !["pending", "timeout"].contains(&behavior) {
        return fail(USAGE, "--probe must be pending or timeout");
    }
    let mut channel = FakeMail;
    channel.send(&text).map_err(|e| crate::error::Fail {
        code: ERR,
        msg: format!("outward send: {e}"),
    })?;
    let mut probe = FakeMailProbe {
        behavior: behavior.into(),
    };
    match probe.read_back(&text) {
        Ok(Some(readback)) => {
            conn.execute(
                "UPDATE outward_receipts SET status='sent',readback=?1 WHERE id=?2",
                params![readback, receipt.id],
            )
            .map_err(db_error)?;
            println!("sent {}", receipt.id);
        }
        Ok(None) => {
            conn.execute(
                "UPDATE outward_receipts SET status='sending' WHERE id=?1",
                [receipt.id],
            )
            .map_err(db_error)?;
            println!("sending {}", receipt.id);
        }
        Err(_) => {
            if !receipt.alarmed {
                conn.execute(
                    "UPDATE outward_receipts SET status='uncertain',alarmed=1 WHERE id=?1",
                    [receipt.id],
                )
                .map_err(db_error)?;
                conn.execute("INSERT INTO events (scope,kind,subject,detail_json,created_at) VALUES (?1,'alarm_raised',?2,'{}',?3)", params![receipt.scope, format!("outward-probe-timeout {}", receipt.id), clock::now()?]).map_err(db_error)?;
                println!("ALARM OUT-3 outward receipt {} is uncertain", receipt.id);
            } else {
                conn.execute(
                    "UPDATE outward_receipts SET status='uncertain' WHERE id=?1",
                    [receipt.id],
                )
                .map_err(db_error)?;
            }
        }
    }
    Ok(OK)
}

fn probe(conn: &Connection, flags: &BTreeMap<String, String>) -> Res<i32> {
    let receipt = row(conn, need(flags, "--id")?)?;
    if receipt.channel != "fake-mail" || receipt.status != "sending" {
        return fail(
            NONE,
            format!(
                "OUT-2 receipt {} is not awaiting a fake-mail read-back",
                receipt.id
            ),
        );
    }
    let readback = need(flags, "--receipt")?;
    if readback.trim().is_empty() {
        return fail(USAGE, "--receipt cannot be empty");
    }
    conn.execute(
        "UPDATE outward_receipts SET status='sent',readback=?1 WHERE id=?2",
        params![readback, receipt.id],
    )
    .map_err(db_error)?;
    println!("sent {}", receipt.id);
    Ok(OK)
}

fn status(conn: &Connection, flags: &BTreeMap<String, String>) -> Res<i32> {
    let receipt = row(conn, need(flags, "--id")?)?;
    println!("{}", receipt.status);
    Ok(OK)
}

fn run(sub: &str, args: &[String], home: &Path) -> Res<i32> {
    let allowed: &[&str] = match sub {
        "enqueue" => &["--scope", "--channel", "--source-rev", "--payload"],
        "approve" | "update-revision" => &["--id", "--source-rev"],
        "send" => &["--id", "--probe"],
        "probe" => &["--id", "--receipt"],
        "status" => &["--id"],
        _ => {
            return fail(
                USAGE,
                "usage: rolekit outward <enqueue|approve|update-revision|send|probe|status>",
            );
        }
    };
    let flags = parse(args, allowed)?;
    let conn = crate::db::open(home)?;
    match sub {
        "enqueue" => enqueue(&conn, home, &flags),
        "approve" => approve(&conn, &flags),
        "update-revision" => update_revision(&conn, &flags),
        "send" => send(&conn, home, &flags),
        "probe" => probe(&conn, &flags),
        "status" => status(&conn, &flags),
        _ => unreachable!(),
    }
}

pub fn dispatch(cmd: &str, args: &[String], home: &Path) -> Option<Res<i32>> {
    (cmd == "outward").then(|| {
        let Some((sub, rest)) = args.split_first() else {
            return fail(USAGE, "usage: rolekit outward <subcommand>");
        };
        run(sub, rest, home)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scope_path_encoding_has_no_path_separators() {
        assert!(
            !scope_dir(Path::new("/tmp/home"), "client/../a")
                .to_string_lossy()
                .contains("client/../a")
        );
    }
}
