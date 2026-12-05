use super::{decode_state, encode_state, sql, transaction};
use crate::error::{Fail, NONE, Res};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

const WEEK: i64 = 7 * 86_400;
const VALID_COMMAND: &str = "rolekit desk shadow sync --legacy NAME";

/// GEN-3: each shadow refusal names DSK-40 and one valid command.
fn refused(why: &str) -> Fail {
    Fail {
        code: NONE,
        msg: format!("refused DSK-40: {why}; valid command: {VALID_COMMAND}"),
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Shadow {
    started_at: i64,
    cursor: Option<String>,
    last_at: i64,
    counts_match: bool,
    retired: bool,
}

impl Shadow {
    pub fn new(now: i64) -> Self {
        Self {
            started_at: now,
            cursor: None,
            last_at: now,
            counts_match: false,
            retired: false,
        }
    }

    pub fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }

    pub fn is_retired(&self) -> bool {
        self.retired
    }

    /// The caller reads the next cursor from the legacy list. Both counts describe that snapshot.
    pub fn advance(&mut self, cursor: &str, legacy: u64, desk: u64, now: i64) -> Res<bool> {
        if self.retired || now < self.last_at || cursor.is_empty() {
            return Err(refused("shadow cursor cannot advance"));
        }
        if self.cursor() == Some(cursor) {
            return Ok(false);
        }
        self.cursor = Some(cursor.into());
        self.last_at = now;
        self.counts_match = legacy == desk;
        Ok(true)
    }

    pub fn retire(&mut self, now: i64) -> Res<bool> {
        if now < self.last_at {
            return Err(refused("shadow clock moved backwards"));
        }
        if !self.counts_match || self.last_at.saturating_sub(self.started_at) < WEEK {
            return Ok(false);
        }
        self.retired = true;
        Ok(true)
    }

    pub fn rollback(&mut self, now: i64) -> Res<()> {
        if now < self.last_at {
            return Err(refused("shadow clock moved backwards"));
        }
        *self = Self::new(now);
        Ok(())
    }
}
/// Keep each legacy list's cursor, counts and retirement state together across restarts.
pub fn update(
    db: &mut Connection,
    scope: &str,
    list: &str,
    now: i64,
    change: impl FnOnce(&mut Shadow) -> Res<bool>,
) -> Res<bool> {
    let tx = transaction(db)?;
    let saved: Option<String> = sql(tx
        .query_row(
            "SELECT state FROM desk_shadow_list WHERE scope=?1 AND name=?2",
            params![scope, list],
            |row| row.get(0),
        )
        .optional())?;
    let mut shadow = saved
        .as_deref()
        .map(decode_state)
        .transpose()?
        .unwrap_or_else(|| Shadow::new(now));
    let result = change(&mut shadow)?;
    sql(tx.execute(
        "INSERT INTO desk_shadow_list VALUES (?1, ?2, ?3)
         ON CONFLICT (scope, name) DO UPDATE SET state=excluded.state",
        params![scope, list, encode_state(&shadow)?],
    ))?;
    sql(tx.commit())?;
    Ok(result)
}

#[cfg(test)]
mod desk {
    use super::*;

    #[test]
    fn shadow_cursor_and_rollback() {
        let mut list = Shadow::new(10);
        assert!(list.advance("a", 2, 1, 11).unwrap());
        assert!(!list.advance("a", 2, 2, 12).unwrap());
        assert!(!list.retire(10 + WEEK).unwrap());
        assert!(list.advance("b", 2, 2, 10 + WEEK).unwrap());
        assert!(list.retire(10 + WEEK).unwrap());
        list.rollback(10 + 2 * WEEK).unwrap();
        assert_eq!(list.cursor(), None);
        assert!(!list.is_retired());
    }
}
