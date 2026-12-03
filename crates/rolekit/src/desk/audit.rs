use super::{sql, transaction};
use crate::error::{NONE, Res, fail};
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
        return fail(NONE, "invalid desk escalation rate or threshold");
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
#[cfg(test)]
mod tests {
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
