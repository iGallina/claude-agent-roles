use super::sql;
use crate::error::Res;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Decision,
    Hands,
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub key: String,
    pub kind: Kind,
    pub title: String,
    pub description: String,
    pub latest_safe_answer_at: Option<i64>,
    pub created_at: i64,
    pub est_minutes: Option<u32>,
    /// The admission lane sets this after checking state, caps and filter evidence.
    #[serde(default)]
    pub owner_visible: bool,
    /// Position in the owner view, 1..n (DSK-35); the view sets it, a stored row has none.
    #[serde(default)]
    pub priority: Option<u32>,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct View {
    pub decisions: Vec<Row>,
    #[serde(rename = "hands_box")]
    pub hands: Vec<Row>,
}

impl View {
    fn build(mut rows: Vec<Row>, slots: usize) -> Self {
        let mut view = Self {
            decisions: Vec::new(),
            hands: Vec::new(),
        };
        if slots == 0 || rows.is_empty() {
            return view;
        }
        let oldest = rows
            .iter()
            .min_by_key(|row| (row.created_at, &row.key))
            .map(|row| row.key.clone());
        rows.sort_by(|a, b| {
            (
                a.latest_safe_answer_at.is_none(),
                a.latest_safe_answer_at,
                a.created_at,
                &a.key,
            )
                .cmp(&(
                    b.latest_safe_answer_at.is_none(),
                    b.latest_safe_answer_at,
                    b.created_at,
                    &b.key,
                ))
        });
        let mut remaining = slots;
        // A hands time box takes one slot regardless of how many hands steps it includes.
        if rows.iter().any(|row| row.kind == Kind::Hands)
            && (remaining > 1
                || rows
                    .iter()
                    .any(|row| row.kind == Kind::Hands && Some(&row.key) == oldest.as_ref()))
        {
            remaining -= 1;
            let (hands, decisions) = rows.into_iter().partition(|row| row.kind == Kind::Hands);
            view.hands = hands;
            rows = decisions;
        }
        rows.retain(|row| row.kind == Kind::Decision);
        if let Some(index) = rows
            .iter()
            .position(|row| Some(&row.key) == oldest.as_ref())
            && index >= remaining
            && remaining > 0
        {
            let reserved = rows.remove(index);
            rows.truncate(remaining - 1);
            rows.push(reserved);
        } else {
            rows.truncate(remaining);
        }
        view.decisions = rows;
        for (n, row) in view
            .decisions
            .iter_mut()
            .chain(view.hands.iter_mut())
            .enumerate()
        {
            row.priority = Some(n as u32 + 1);
        }
        view
    }

    pub fn markdown(&self) -> String {
        use std::fmt::Write as _;
        let mut body = String::from("# Owner Desk\n");
        for (heading, rows) in [
            ("Decisions", &self.decisions),
            ("Hands time box", &self.hands),
        ] {
            if rows.is_empty() {
                continue;
            }
            let _ = writeln!(body, "\n## {heading}\n");
            for row in rows {
                let _ = write!(body, "- **{}** {}", literal(&row.key), literal(&row.title));
                if let Some(minutes) = row.est_minutes {
                    let _ = write!(body, " ({minutes} min)");
                }
                let _ = writeln!(body, "\n  {}", literal(&row.description));
            }
        }
        body
    }
}

fn literal(text: &str) -> String {
    let mut escaped = String::new();
    for ch in text.chars() {
        if ch.is_control() {
            escaped.push(' ');
        } else {
            if ch.is_ascii_punctuation() {
                escaped.push('\\');
            }
            escaped.push(ch);
        }
    }
    escaped
}

pub(super) fn save(db: &Connection, scope: &str, row: &Row) -> Res<()> {
    sql(db.execute(
        "INSERT INTO desk_view_row VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (scope, key) DO UPDATE SET kind=excluded.kind, title=excluded.title,
         description=excluded.description, latest_safe_answer_at=excluded.latest_safe_answer_at,
         created_at=excluded.created_at, est_minutes=excluded.est_minutes, owner_visible=excluded.owner_visible",
        params![scope, row.key, if row.kind == Kind::Hands { "hands" } else { "decision" },
            row.title, row.description, row.latest_safe_answer_at, row.created_at, row.est_minutes, row.owner_visible],
    ))?;
    Ok(())
}

/// Read canonical Desk items when the core migration is installed.
fn core_rows(db: &Connection, scope: &str) -> Res<Vec<Row>> {
    if !super::has_core_store(db)? {
        return Ok(Vec::new());
    }
    let registry = crate::desk::filter::Registry::default();
    let mut query = sql(db.prepare(
        "SELECT data FROM desk_items WHERE scope=?1
         AND lower(state) IN ('admitted','ownerqueue','owner_queue')
         AND NOT coalesce(json_extract(data,'$.queued'),0)",
    ))?;
    let bodies = sql(query.query_map([scope], |row| row.get::<_, String>(0)))?;
    let mut rows = Vec::new();
    for body in bodies {
        let data: serde_json::Value = super::decode_state(&sql(body)?)?;
        let record = data["filter_ref"].as_str().unwrap_or_default();
        let permitted = match data["filter_evidence"].as_str() {
            Some("hands") => registry.hands_steps.contains(record),
            Some("owner-only") => {
                (record != "owner-fact" || data["lookup_ran"].as_bool() == Some(true))
                    && (registry.one_way_rows.contains(record)
                        || registry.owner_topics.contains(record))
            }
            _ => false,
        };
        if permitted {
            let mut row: Row = serde_json::from_value(data).map_err(super::state_error)?;
            if !super::is_frozen(db, scope, &row.key)? {
                row.owner_visible = true;
                rows.push(row);
            }
        }
    }
    Ok(rows)
}

pub(super) fn query(
    db: &Connection,
    scope: &str,
    slots: usize,
    load_text: impl Fn(&mut Row) -> Res<()>,
) -> Res<View> {
    let mut query = sql(db.prepare(
        "SELECT key, kind, title, description, latest_safe_answer_at, created_at, est_minutes
         FROM desk_view_row WHERE scope=?1 AND owner_visible",
    ))?;
    let rows = sql(query.query_map([scope], |row| {
        Ok(Row {
            key: row.get(0)?,
            kind: if row.get::<_, String>(1)? == "hands" {
                Kind::Hands
            } else {
                Kind::Decision
            },
            title: row.get(2)?,
            description: row.get(3)?,
            latest_safe_answer_at: row.get(4)?,
            created_at: row.get(5)?,
            est_minutes: row.get(6)?,
            owner_visible: true,
            priority: None,
        })
    }))?;
    let mut rows: Vec<Row> = sql(rows.collect())?;
    for row in &mut rows {
        load_text(row)?;
    }
    let mut core = core_rows(db, scope)?;
    for row in &mut core {
        load_text(row)?;
    }
    rows.retain(|row| !core.iter().any(|item| row.key == item.key));
    rows.extend(core);
    Ok(View::build(rows, slots))
}

/// Roster minutes in the owner's local day. The caller supplies local time.
pub struct Schedule {
    times: [u16; 2],
    quiet: (u16, u16),
}

impl Schedule {
    pub fn new(times: [u16; 2], quiet: (u16, u16)) -> Res<Self> {
        let value = Self { times, quiet };
        if times[0] >= times[1]
            || times[1] >= 1_440
            || quiet.0 >= 1_440
            || quiet.1 >= 1_440
            || times.into_iter().any(|minute| value.in_quiet(minute))
        {
            return Err(super::refused(
                "DSK-36",
                "invalid desk batch or quiet hours",
                "set desk.delivery in roster.json, then rolekit desk deliver",
            ));
        }
        Ok(value)
    }

    /// Record the batch reservation once per local day. Pass a transactional connection
    /// when the caller has a durable delivery queue.
    pub fn claim(
        &self,
        db: &Connection,
        scope: &str,
        local_day: i64,
        minute: u16,
    ) -> Res<Option<usize>> {
        let Some(batch) = self.batch(minute) else {
            return Ok(None);
        };
        let changed = sql(db.execute(
            "INSERT OR IGNORE INTO desk_view_batch VALUES (?1, ?2, ?3)",
            params![scope, local_day, batch as u16],
        ))?;
        Ok((changed == 1).then_some(batch))
    }

    fn in_quiet(&self, minute: u16) -> bool {
        let (start, end) = self.quiet;
        if start <= end {
            (start..end).contains(&minute)
        } else {
            minute >= start || minute < end
        }
    }

    pub fn batch(&self, minute: u16) -> Option<usize> {
        if minute >= 1_440 || self.in_quiet(minute) {
            return None;
        }
        self.times.iter().rposition(|&time| time <= minute)
    }
}
#[cfg(test)]
mod desk {
    use super::*;

    #[test]
    fn owner_view_order() {
        let rows = [
            Row::fixture("hands", Kind::Hands, 2, 1),
            Row::fixture("oldest", Kind::Decision, 99, 0),
            Row::fixture("due", Kind::Decision, 1, 2),
            Row::fixture("later", Kind::Decision, 3, 3),
        ];
        let view = View::build(rows.into(), 3);
        assert_eq!(
            view.decisions
                .iter()
                .map(|r| r.key.as_str())
                .collect::<Vec<_>>(),
            ["due", "oldest"]
        );
        assert_eq!(view.hands[0].key, "hands");
    }

    #[test]
    fn two_batches_and_quiet_hours() {
        let schedule = Schedule::new([540, 900], (1200, 480)).unwrap();
        assert_eq!(schedule.batch(480), None);
        assert_eq!(schedule.batch(550), Some(0));
        assert_eq!(schedule.batch(950), Some(1));
        assert_eq!(schedule.batch(1200), None);
        assert!(Schedule::new([420, 900], (1200, 480)).is_err());
    }
}

#[cfg(test)]
impl Row {
    fn fixture(key: &str, kind: Kind, latest: i64, created_at: i64) -> Self {
        Self {
            key: key.into(),
            kind,
            title: key.into(),
            description: format!("{key} details"),
            latest_safe_answer_at: Some(latest),
            created_at,
            est_minutes: None,
            owner_visible: true,
            priority: None,
        }
    }
}

#[cfg(test)]
#[test]
fn batch_claims_once_per_slot_and_local_day() {
    let db = Connection::open_in_memory().unwrap();
    super::migrate(&db).unwrap();
    let schedule = Schedule::new([540, 900], (1200, 480)).unwrap();
    assert_eq!(schedule.claim(&db, "scope", 12, 550).unwrap(), Some(0));
    assert_eq!(schedule.claim(&db, "scope", 12, 560).unwrap(), None);
    assert_eq!(schedule.claim(&db, "scope", 12, 950).unwrap(), Some(1));
    assert_eq!(schedule.claim(&db, "scope", 12, 1200).unwrap(), None);
    assert_eq!(schedule.claim(&db, "scope", 13, 550).unwrap(), Some(0));
}
