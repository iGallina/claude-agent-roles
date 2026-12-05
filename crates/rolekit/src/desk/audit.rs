use super::{sql, transaction};
use crate::error::Res;
use rusqlite::{Connection, params};
use serde::Serialize;

const DAY: i64 = 86_400;
const WEEK: i64 = 7 * DAY;
const EPOCH_WEEK_START: i64 = -3 * DAY;

#[derive(Clone, Copy)]
pub enum EventKind {
    Refused,
    CapHit,
    ParentAnswered,
}

impl EventKind {
    fn name(self) -> &'static str {
        match self {
            Self::Refused => "refused",
            Self::CapHit => "cap_hit",
            Self::ParentAnswered => "parent_answered",
        }
    }
}

/// Mirror one relevant event ID from the ledger. Replay keeps the original row.
pub fn record(
    db: &Connection,
    scope: &str,
    id: i64,
    role: &str,
    kind: EventKind,
    at: i64,
) -> Res<()> {
    sql(db.execute(
        "INSERT OR IGNORE INTO desk_audit_event VALUES (?1, ?2, ?3, ?4, ?5)",
        params![scope, id, role, kind.name(), at],
    ))?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Event {
    id: i64,
    role: String,
    kind: String,
    at: i64,
}

pub fn sample_week(db: &mut Connection, scope: &str, now: i64, limit: u32) -> Res<Vec<Event>> {
    let week = (now - EPOCH_WEEK_START).div_euclid(WEEK);
    let start = EPOCH_WEEK_START + week * WEEK;
    let tx = transaction(db)?;
    if sql(tx.execute(
        "INSERT OR IGNORE INTO desk_audit_week VALUES (?1, ?2)",
        params![scope, week],
    ))? == 1
    {
        sql(tx.execute(
            "INSERT INTO desk_audit_sample
             SELECT scope, ?2, id FROM desk_audit_event
             WHERE scope=?1 AND at>=?3 AND at<?4 ORDER BY RANDOM() LIMIT ?5",
            params![scope, week, start - WEEK, start, limit],
        ))?;
    }
    let rows = {
        let mut query = sql(tx.prepare(
            "SELECT e.id, e.role, e.kind, e.at FROM desk_audit_sample s
             JOIN desk_audit_event e USING (scope, id) WHERE s.scope=?1 AND s.week=?2 ORDER BY e.id",
        ))?;
        sql(sql(query.query_map(params![scope, week], |row| {
            Ok(Event {
                id: row.get(0)?,
                role: row.get(1)?,
                kind: row.get(2)?,
                at: row.get(3)?,
            })
        }))?
        .collect())?
    };
    sql(tx.commit())?;
    Ok(rows)
}

pub const DEFAULT_THRESHOLD_PERCENT: u32 = 50;

pub struct Rate {
    pub escalated: u32,
    pub total: u32,
}

/// The caller supplies the current and previous 28-day rates from the scoped ledger.
pub fn observe_rate(
    db: &Connection,
    scope: &str,
    role: &str,
    current: Rate,
    historical: Rate,
    threshold: u32,
) -> Res<bool> {
    if threshold > 100
        || current.escalated > current.total
        || historical.escalated > historical.total
    {
        return Err(super::refused(
            "DSK-30",
            "invalid desk escalation rate or threshold",
            "rolekit desk audit-escalation --role ROLE",
        ));
    }
    if current.total == 0 || historical.total == 0 {
        return Ok(false);
    }
    let actual = u128::from(current.escalated) * u128::from(historical.total) * 100;
    let minimum =
        u128::from(historical.escalated) * u128::from(current.total) * u128::from(threshold);
    if actual < minimum {
        return Ok(sql(db.execute(
            "INSERT OR IGNORE INTO desk_audit_alarm VALUES (?1, ?2)",
            params![scope, role],
        ))? == 1);
    }
    sql(db.execute(
        "DELETE FROM desk_audit_alarm WHERE scope=?1 AND role=?2",
        params![scope, role],
    ))?;
    Ok(false)
}
#[derive(Serialize)]
pub struct LedgerEvent {
    id: i64,
    role: String,
    kind: String,
    at: String,
}

pub fn events(db: &Connection, scope: &str) -> Res<Vec<LedgerEvent>> {
    let mut query = sql(
        db.prepare("SELECT id, subject, kind, created_at FROM events WHERE scope=?1 ORDER BY id")
    )?;
    let rows = sql(query.query_map([scope], |row| {
        Ok(LedgerEvent {
            id: row.get(0)?,
            role: row.get(1)?,
            kind: row.get(2)?,
            at: row.get(3)?,
        })
    }))?;
    sql(rows.collect())
}

pub fn import_events(db: &mut Connection, scope: &str) -> Res<()> {
    let tx = transaction(db)?;
    // Ledger answers preserve the original ask and answering role. Operators can answer
    // through other paths, so require an answer from the role that received the ask.
    sql(tx.execute(
        "INSERT INTO events(scope, kind, subject, detail_json, created_at)
         SELECT a.scope, 'parent_answered', q.from_role,
                json_object('answer_id', a.id), a.created_at
         FROM messages a JOIN messages q ON q.id=a.parent_id AND q.scope=a.scope
         WHERE a.scope=?1 AND a.kind='answer' AND q.kind='ask' AND a.from_role=q.to_role
         AND NOT EXISTS (SELECT 1 FROM events e WHERE e.scope=a.scope AND e.kind='parent_answered'
                         AND json_extract(e.detail_json,'$.answer_id')=a.id)",
        [scope],
    ))?;
    sql(tx.execute(
        "INSERT OR IGNORE INTO desk_audit_event
         SELECT scope, id, subject, kind, unixepoch(created_at)
         FROM events WHERE scope=?1 AND unixepoch(created_at) IS NOT NULL AND
           (kind IN ('cap_hit', 'parent_answered') OR
            (kind='refused' AND (subject LIKE 'desk%' OR
             json_extract(detail_json,'$.requirement') LIKE 'DSK-%')))",
        [scope],
    ))?;
    sql(tx.commit())
}

pub fn threshold(home: &std::path::Path) -> Res<u32> {
    match super::exec_cli::desk_setting(home, "audit_threshold_percent")? {
        None => Ok(DEFAULT_THRESHOLD_PERCENT),
        Some(value) => serde_json::from_value(value).map_err(|_| {
            super::refused(
                "DSK-30",
                "invalid Desk audit threshold",
                "set desk.audit_threshold_percent in roster.json, then rolekit desk audit-escalation --role ROLE",
            )
        }),
    }
}

pub fn check_ledger_rate(
    db: &Connection,
    scope: &str,
    role: &str,
    now: i64,
    minimum: u32,
) -> Res<bool> {
    let rate = |start: i64, end: i64| {
        sql(db.query_row(
            "SELECT count(*) FILTER (WHERE kind='escalate'), count(*)
         FROM messages WHERE scope=?1 AND from_role=?2 AND kind IN ('ask','escalate')
         AND unixepoch(created_at)>?3 AND unixepoch(created_at)<=?4",
            params![scope, role, start, end],
            |row| {
                Ok(Rate {
                    escalated: row.get(0)?,
                    total: row.get(1)?,
                })
            },
        ))
    };
    let historical_end = now - WEEK;
    observe_rate(
        db,
        scope,
        role,
        rate(historical_end, now)?,
        rate(historical_end - 28 * DAY, historical_end)?,
        minimum,
    )
}

#[cfg(test)]
mod desk {
    use super::*;

    #[test]
    fn audit_sample_each_week() {
        let mut db = Connection::open_in_memory().unwrap();
        super::super::migrate(&db).unwrap();
        for (id, kind) in [
            (1, EventKind::Refused),
            (2, EventKind::CapHit),
            (3, EventKind::ParentAnswered),
        ] {
            record(&db, "scope", id, "worker", kind, DAY).unwrap();
            record(&db, "scope", id, "worker", kind, DAY).unwrap();
        }
        let sample = sample_week(&mut db, "scope", 7 * DAY, 2).unwrap();
        assert_eq!(sample.len(), 2);
        assert_eq!(sample_week(&mut db, "scope", 7 * DAY, 2).unwrap(), sample);
        assert!(
            sample_week(&mut db, "other", 7 * DAY, 2)
                .unwrap()
                .is_empty()
        );
    }
}
