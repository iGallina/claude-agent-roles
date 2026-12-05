//! Offline outward commands backed by the receipt table and a fake-mail channel.

use super::{Probe, SendChannel, Status, allowed, payload_hash};
use crate::clock;
use crate::error::{ERR, OK, Res, USAGE, fail, refuse_why};
use crate::ledger::caller::{self, Caller};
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
    match conn
        .query_row(
            "SELECT id, scope, channel, source_revision, payload_hash, payload_path, status, alarmed FROM outward_receipts WHERE id=?1",
            [id],
            |r| {
                Ok(ReceiptRow {
                    id: r.get(0)?,
                    scope: r.get(1)?,
                    channel: r.get(2)?,
                    source_revision: r.get(3)?,
                    payload_hash: r.get(4)?,
                    payload_path: r.get(5)?,
                    status: r.get(6)?,
                    alarmed: r.get::<_, i64>(7)? != 0,
                })
            },
        )
        .optional()
        .map_err(db_error)?
    {
        Some(receipt) => Ok(receipt),
        None => refuse_why(
            "OUT-1",
            format!("unknown outward receipt {id}"),
            "rolekit outward enqueue --scope <SCOPE> --channel fake-mail --source-rev <REV> --payload <PATH>",
        ),
    }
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
    let scope = match who(conn)? {
        Caller::Operator => need(flags, "--scope")?.to_owned(),
        Caller::Session(l) => {
            if flags.get("--scope").is_some_and(|s| *s != l.scope) {
                return refuse_why(
                    "ORG-3",
                    format!("a session enqueues only in its own scope ({})", l.scope),
                    &format!(
                        "rolekit outward enqueue --scope {} --channel fake-mail --source-rev <REV> --payload <PATH>",
                        l.scope
                    ),
                );
            }
            l.scope
        }
    };
    let scope = scope.as_str();
    let channel = need(flags, "--channel")?;
    let revision = need(flags, "--source-rev")?;
    let source = Path::new(need(flags, "--payload")?);
    if scope.trim().is_empty() {
        return fail(USAGE, "--scope cannot be empty");
    }
    if channel != "fake-mail" {
        return refuse_why(
            "OUT-3",
            "fake channel supports fake-mail only",
            "rolekit outward enqueue --scope <SCOPE> --channel fake-mail --source-rev <REV> --payload <PATH>",
        );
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
        return refuse_why(
            "STO-2",
            "outward payload source must be inside ROLEKIT_HOME",
            "rolekit outward enqueue --scope <SCOPE> --channel fake-mail --source-rev <REV> --payload <PATH_IN_ROLEKIT_HOME>",
        );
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
    event(&tx, scope, "outward_enqueued", &format!("outward {id}"))?;
    tx.commit().map_err(db_error)?;
    println!("{id}");
    Ok(OK)
}

const FAKE_MAIL_LOG: &str = "fake-mail.log";
/// Seconds a row may rest in `sending` before `tick` calls it `uncertain` (OUT-3).
const SENDING_MAX_SECS: i64 = 300;

fn who(conn: &Connection) -> Res<Caller> {
    caller::from_env(conn)
}

/// DOOR-5: approving, sending, reading back and reconciling are operator acts. A session never
/// does them, so a session cannot approve and send its own text.
fn operator_only(conn: &Connection, verb: &str) -> Res<()> {
    match who(conn)? {
        Caller::Operator => Ok(()),
        Caller::Session(l) => refuse_why(
            "DOOR-5",
            format!(
                "`outward {verb}` is an operator act; {} is a session",
                l.role_key
            ),
            "rolekit ask --options <JSON_PATH>",
        ),
    }
}

/// A session reaches only the rows of its own scope.
fn scope_check(caller: &Caller, receipt: &ReceiptRow) -> Res<()> {
    match caller {
        Caller::Session(l) if l.scope != receipt.scope => refuse_why(
            "STO-2",
            format!(
                "receipt {} is outside the scope of {}",
                receipt.id, l.role_key
            ),
            "rolekit outward status --id <ID>",
        ),
        _ => Ok(()),
    }
}

fn event(conn: &Connection, scope: &str, kind: &str, subject: &str) -> Res<()> {
    conn.execute(
        "INSERT INTO events (scope,kind,subject,detail_json,created_at) VALUES (?1,?2,?3,'{}',?4)",
        params![scope, kind, subject, clock::now()?],
    )
    .map_err(db_error)?;
    Ok(())
}

/// The one door for a status change: the shared table decides, the update is compare-and-set on
/// the old status, and each change writes one `events` row (STO-3).
fn transition(
    conn: &Connection,
    receipt: &ReceiptRow,
    to: Status,
    set: &str,
    args: &[&dyn rusqlite::ToSql],
) -> Res<()> {
    let from = Status::parse(&receipt.status).ok_or_else(|| crate::error::Fail {
        code: ERR,
        msg: format!(
            "receipt {} has unknown status {}",
            receipt.id, receipt.status
        ),
    })?;
    if !allowed(from, to) {
        return refuse_why(
            "OUT-1",
            format!(
                "receipt {} cannot go from {} to {}",
                receipt.id,
                from.as_str(),
                to.as_str()
            ),
            &format!("rolekit outward status --id {}", receipt.id),
        );
    }
    let sql = format!(
        "UPDATE outward_receipts SET status=?1{}{set} WHERE id=?2 AND status=?3",
        if set.is_empty() { "" } else { "," }
    );
    let to_text = to.as_str();
    let mut all: Vec<&dyn rusqlite::ToSql> = vec![&to_text, &receipt.id, &receipt.status];
    all.extend_from_slice(args);
    let changed = conn.execute(&sql, all.as_slice()).map_err(db_error)?;
    if changed != 1 {
        return refuse_why(
            "OUT-1",
            format!("receipt {} changed while this command ran", receipt.id),
            &format!("rolekit outward status --id {}", receipt.id),
        );
    }
    event(
        conn,
        &receipt.scope,
        &format!("outward_{}", to.as_str()),
        &format!("outward {}", receipt.id),
    )
}

fn approval_origin(flags: &BTreeMap<String, String>, receipt: &ReceiptRow) -> Res<String> {
    if let Some(path) = flags.get("--origin") {
        return crate::origin::read_origin(path);
    }
    Ok(serde_json::json!({
        "who": "operator",
        "at": clock::now()?,
        "verbatim": format!("outward approve --id {} --source-rev {}", receipt.id, receipt.source_revision),
        "source": "cli",
    })
    .to_string())
}

fn approve(conn: &Connection, home: &Path, flags: &BTreeMap<String, String>) -> Res<i32> {
    operator_only(conn, "approve")?;
    let receipt = row(conn, need(flags, "--id")?)?;
    let revision = need(flags, "--source-rev")?;
    if receipt.status != "pending_approval" || receipt.source_revision != revision {
        let valid = if receipt.status == "pending_approval" {
            format!(
                "rolekit outward approve --id {} --source-rev {}",
                receipt.id, receipt.source_revision
            )
        } else {
            format!("rolekit outward status --id {}", receipt.id)
        };
        return refuse_why(
            "OUT-1",
            format!(
                "receipt {} is {} at source revision {}",
                receipt.id, receipt.status, receipt.source_revision
            ),
            &valid,
        );
    }
    payload(home, &receipt)?;
    let origin = approval_origin(flags, &receipt)?;
    transition(
        conn,
        &receipt,
        Status::Approved,
        "approval_origin=?4,approved_hash=?5",
        &[&origin, &receipt.payload_hash],
    )?;
    println!("approved {}", receipt.id);
    Ok(OK)
}

fn update_revision(conn: &Connection, flags: &BTreeMap<String, String>) -> Res<i32> {
    let caller = who(conn)?;
    let receipt = row(conn, need(flags, "--id")?)?;
    scope_check(&caller, &receipt)?;
    if !matches!(receipt.status.as_str(), "pending_approval" | "approved") {
        return refuse_why(
            "OUT-1",
            format!(
                "receipt {} cannot change revision from {}",
                receipt.id, receipt.status
            ),
            &format!("rolekit outward status --id {}", receipt.id),
        );
    }
    let revision = need(flags, "--source-rev")?;
    transition(
        conn,
        &receipt,
        Status::PendingApproval,
        "source_revision=?4,readback=NULL,approval_origin=NULL,approved_hash=NULL",
        &[&revision],
    )?;
    println!("pending_approval {}", receipt.id);
    Ok(OK)
}

/// The offline channel: a send appends one line to `fake-mail.log` in the home; the read-back
/// finds that line. A real channel replaces this file behind the same two traits.
struct FakeMail {
    log: PathBuf,
    id: i64,
}
impl SendChannel for FakeMail {
    fn send(&mut self, _: &str) -> Result<(), String> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
            .map_err(|e| e.to_string())?;
        writeln!(file, "{}", self.id).map_err(|e| e.to_string())
    }
}
struct FakeMailProbe {
    log: PathBuf,
    id: i64,
    behavior: String,
}
impl Probe for FakeMailProbe {
    fn read_back(&mut self, _: &str) -> Result<Option<String>, String> {
        match self.behavior.as_str() {
            "timeout" => Err("probe timed out".into()),
            "pending" => Ok(None),
            _ => {
                let text = fs::read_to_string(&self.log).unwrap_or_default();
                let wanted = self.id.to_string();
                Ok(text
                    .lines()
                    .any(|l| l == wanted)
                    .then(|| format!("fake-mail:{}", self.id)))
            }
        }
    }
}

/// The row becomes `uncertain`. The first time, one `alarm_raised` row is written and the alarm
/// line is returned for the caller to print once (N-14).
fn uncertain(conn: &Connection, receipt: &ReceiptRow, why: &str) -> Res<Option<String>> {
    transition(conn, receipt, Status::Uncertain, "alarmed=1", &[])?;
    if receipt.alarmed {
        return Ok(None);
    }
    event(
        conn,
        &receipt.scope,
        "alarm_raised",
        &format!("outward-uncertain {} {why}", receipt.id),
    )?;
    Ok(Some(alarm_line(receipt.id)))
}

fn alarm_line(id: i64) -> String {
    format!("ALARM OUT-3 outward receipt {id} is uncertain")
}

fn read_back(
    conn: &Connection,
    home: &Path,
    receipt: &ReceiptRow,
    text: &str,
    behavior: &str,
) -> Res<()> {
    let mut probe = FakeMailProbe {
        log: home.join(FAKE_MAIL_LOG),
        id: receipt.id,
        behavior: behavior.into(),
    };
    match probe.read_back(text) {
        Ok(Some(readback)) => {
            transition(conn, receipt, Status::Sent, "readback=?4", &[&readback])?;
            println!("sent {}", receipt.id);
        }
        Ok(None) => println!("sending {}", receipt.id),
        Err(_) => {
            if let Some(line) = uncertain(conn, receipt, "probe-timeout")? {
                println!("{line}");
            }
        }
    }
    Ok(())
}

fn send(conn: &Connection, home: &Path, flags: &BTreeMap<String, String>) -> Res<i32> {
    operator_only(conn, "send")?;
    let receipt = row(conn, need(flags, "--id")?)?;
    if receipt.status != "approved" {
        let valid = if receipt.status == "pending_approval" {
            format!(
                "rolekit outward approve --id {} --source-rev {}",
                receipt.id, receipt.source_revision
            )
        } else {
            format!("rolekit outward status --id {}", receipt.id)
        };
        return refuse_why(
            "OUT-1",
            format!(
                "receipt {} is {}, not approved; nothing is sent",
                receipt.id, receipt.status
            ),
            &valid,
        );
    }
    if receipt.channel != "fake-mail" {
        return refuse_why(
            "OUT-3",
            "fake channel supports fake-mail only",
            "rolekit outward enqueue --scope <SCOPE> --channel fake-mail --source-rev <REV> --payload <PATH>",
        );
    }
    let text = payload(home, &receipt)?;
    let behavior = flags.get("--probe").map(String::as_str).unwrap_or("read");
    if !["read", "pending", "timeout"].contains(&behavior) {
        return fail(USAGE, "--probe must be read, pending or timeout");
    }
    // Section 9 row 7: the row is `sending` and committed before the channel is called.
    let started = clock::now()?;
    transition(
        conn,
        &receipt,
        Status::Sending,
        "sending_at=?4",
        &[&started],
    )?;
    let receipt = row(conn, &receipt.id.to_string())?;
    let mut channel = FakeMail {
        log: home.join(FAKE_MAIL_LOG),
        id: receipt.id,
    };
    if let Err(e) = channel.send(&text) {
        if let Some(line) = uncertain(conn, &receipt, "send-error")? {
            println!("{line}");
        }
        return fail(ERR, format!("outward send: {e}"));
    }
    // F-14: a fault variable acts on a sandbox home only.
    if crate::db::is_sandbox(home)
        && std::env::var("ROLEKIT_OUTWARD_FAULT").as_deref() == Ok("after-send")
    {
        return fail(ERR, "outward send: fault injected after the channel call");
    }
    read_back(conn, home, &receipt, &text, behavior)?;
    Ok(OK)
}

fn probe(conn: &Connection, home: &Path, rest: &[String]) -> Res<i32> {
    if rest.iter().any(|a| a == "--receipt") {
        return refuse_why(
            "OUT-2",
            "`outward probe` takes no --receipt; code reads the channel",
            "rolekit outward probe --id <ID>",
        );
    }
    let flags = parse(rest, &["--id"])?;
    operator_only(conn, "probe")?;
    let receipt = row(conn, need(&flags, "--id")?)?;
    if receipt.status != "sending" {
        return refuse_why(
            "OUT-2",
            format!(
                "receipt {} is {}, not awaiting a read-back",
                receipt.id, receipt.status
            ),
            &format!("rolekit outward status --id {}", receipt.id),
        );
    }
    let text = payload(home, &receipt)?;
    read_back(conn, home, &receipt, &text, "read")?;
    Ok(OK)
}

/// OUT-3: only the operator reconciles an `uncertain` row, and only with a stated result.
fn reconcile(conn: &Connection, flags: &BTreeMap<String, String>) -> Res<i32> {
    operator_only(conn, "reconcile")?;
    let receipt = row(conn, need(flags, "--id")?)?;
    if receipt.status != "uncertain" {
        return refuse_why(
            "OUT-3",
            format!(
                "receipt {} is {}; only an uncertain row is reconciled",
                receipt.id, receipt.status
            ),
            &format!("rolekit outward status --id {}", receipt.id),
        );
    }
    match need(flags, "--result")? {
        "sent" => {
            let readback = need(flags, "--receipt")?;
            if readback.trim().is_empty() {
                return fail(USAGE, "--receipt cannot be empty");
            }
            transition(conn, &receipt, Status::Sent, "readback=?4", &[&readback])?;
            println!("sent {}", receipt.id);
        }
        "not-sent" => {
            transition(
                conn,
                &receipt,
                Status::PendingApproval,
                "readback=NULL,approval_origin=NULL,approved_hash=NULL,alarmed=0",
                &[],
            )?;
            println!("pending_approval {}", receipt.id);
        }
        _ => return fail(USAGE, "--result must be sent or not-sent"),
    }
    Ok(OK)
}

/// `rolekit tick`: a row that rests in `sending` past the limit becomes `uncertain`, with one
/// alarm. Tick never sends and never retries (OUT-3).
pub fn tick(home: &Path, now: i64) -> Res<Vec<String>> {
    let conn = crate::db::open(home)?;
    let mut lines = Vec::new();
    let ids: Vec<i64> = {
        let mut st = conn
            .prepare("SELECT id FROM outward_receipts WHERE status='sending' ORDER BY id")
            .map_err(db_error)?;
        st.query_map([], |r| r.get(0))
            .map_err(db_error)?
            .collect::<Result<_, _>>()
            .map_err(db_error)?
    };
    for id in ids {
        let receipt = row(&conn, &id.to_string())?;
        let since: Option<String> = conn
            .query_row(
                "SELECT sending_at FROM outward_receipts WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        let old = since
            .as_deref()
            .and_then(clock::parse_rfc3339)
            .is_none_or(|t| now - t >= SENDING_MAX_SECS);
        if old && let Some(line) = uncertain(&conn, &receipt, "sending-too-long")? {
            lines.push(line);
        }
    }
    Ok(lines)
}

fn status(conn: &Connection, flags: &BTreeMap<String, String>) -> Res<i32> {
    let caller = who(conn)?;
    let receipt = row(conn, need(flags, "--id")?)?;
    scope_check(&caller, &receipt)?;
    println!("{}", receipt.status);
    Ok(OK)
}

fn run(sub: &str, args: &[String], home: &Path) -> Res<i32> {
    let allowed: &[&str] = match sub {
        "enqueue" => &["--scope", "--channel", "--source-rev", "--payload"],
        "approve" => &["--id", "--source-rev", "--origin"],
        "update-revision" => &["--id", "--source-rev"],
        "send" => &["--id", "--probe"],
        "probe" => &[],
        "reconcile" => &["--id", "--result", "--receipt"],
        "status" => &["--id"],
        _ => {
            return fail(
                USAGE,
                "usage: rolekit outward <enqueue|approve|update-revision|send|probe|reconcile|status>",
            );
        }
    };
    if sub == "probe" {
        return probe(&crate::db::open(home)?, home, args);
    }
    let flags = parse(args, allowed)?;
    let conn = crate::db::open(home)?;
    match sub {
        "enqueue" => enqueue(&conn, home, &flags),
        "approve" => approve(&conn, home, &flags),
        "update-revision" => update_revision(&conn, &flags),
        "send" => send(&conn, home, &flags),
        "reconcile" => reconcile(&conn, &flags),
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
