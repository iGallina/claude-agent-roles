//! In-memory stores for tests and drills. One mutex is the store write lock.
use super::model::*;
use crate::error::Res;
use std::sync::Mutex;

#[derive(Default)]
pub struct MemLeases {
    rows: Mutex<Vec<Lease>>,
}

impl MemLeases {
    pub fn new() -> MemLeases {
        MemLeases::default()
    }
}

fn newest<'a>(rows: &'a [Lease], role: &str) -> Option<&'a Lease> {
    rows.iter()
        .filter(|l| l.role_key == role)
        .max_by_key(|l| l.generation)
}

impl LeaseStore for MemLeases {
    fn bind(&self, b: Bind) -> Res<Lease> {
        let mut rows = self.rows.lock().unwrap();
        let top = newest(&rows, &b.role_key).cloned();
        if let Some(t) = &top
            && matches!(t.state, LeaseState::Active | LeaseState::Rotating)
        {
            return refuse(
                "LSE-1",
                &format!("{} already has a holder", b.role_key),
                "rolekit rotate --role <key>",
            );
        }
        let lease = Lease {
            generation: top.map_or(1, |t| t.generation + 1),
            state: LeaseState::Active,
            role_key: b.role_key,
            holder_session_id: b.session,
            spawned_by_role: b.spawned_by_role,
            reply_to_role: b.reply_to_role,
            scope: b.scope,
            kind: b.kind,
            done_when: b.done_when,
        };
        rows.push(lease.clone());
        Ok(lease)
    }

    fn current(&self, role_key: &str) -> Option<Lease> {
        newest(&self.rows.lock().unwrap(), role_key).cloned()
    }

    fn find_by_session(&self, session: &str) -> Option<Lease> {
        self.rows
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|l| l.holder_session_id == session)
            .cloned()
    }

    fn active(&self) -> Vec<Lease> {
        let mut v: Vec<Lease> = self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.state == LeaseState::Active)
            .cloned()
            .collect();
        v.sort_by(|a, b| a.role_key.cmp(&b.role_key));
        v
    }

    fn all(&self) -> Vec<Lease> {
        self.rows.lock().unwrap().clone()
    }

    fn begin_rotation(&self, role_key: &str, generation: u64) -> Res<Lease> {
        let mut rows = self.rows.lock().unwrap();
        let Some(top) = rows
            .iter_mut()
            .filter(|l| l.role_key == role_key)
            .max_by_key(|l| l.generation)
        else {
            return refuse(
                "LSE-3",
                &format!("{role_key} has no lease"),
                "rolekit status",
            );
        };
        if top.state == LeaseState::Rotating {
            return refuse(
                "LIF-4",
                &format!("{role_key} is already rotating"),
                "rolekit tick",
            );
        }
        if top.state != LeaseState::Active || top.generation != generation {
            return refuse(
                "LSE-3",
                &format!("{role_key} generation {generation} is stale"),
                "rolekit status",
            );
        }
        top.state = LeaseState::Rotating;
        Ok(top.clone())
    }

    fn finish_rotation(&self, role_key: &str, session: &str) -> Res<Lease> {
        let mut rows = self.rows.lock().unwrap();
        let Some(old) = rows
            .iter_mut()
            .filter(|l| l.role_key == role_key)
            .max_by_key(|l| l.generation)
        else {
            return refuse(
                "LSE-3",
                &format!("{role_key} has no lease"),
                "rolekit status",
            );
        };
        if old.state != LeaseState::Rotating {
            return refuse(
                "LSE-3",
                &format!("{role_key} is not rotating"),
                "rolekit status",
            );
        }
        old.state = LeaseState::Retired;
        let new = Lease {
            generation: old.generation + 1,
            state: LeaseState::Active,
            holder_session_id: session.into(),
            ..old.clone()
        };
        rows.push(new.clone());
        Ok(new)
    }

    fn abort_rotation(&self, role_key: &str) {
        let mut rows = self.rows.lock().unwrap();
        if let Some(l) = rows
            .iter_mut()
            .filter(|l| l.role_key == role_key)
            .max_by_key(|l| l.generation)
            && l.state == LeaseState::Rotating
        {
            l.state = LeaseState::Active;
        }
    }

    fn stale_rotating(&self) -> Vec<Lease> {
        self.rows
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.state == LeaseState::Rotating)
            .cloned()
            .collect()
    }

    fn set_vacant(&self, role_key: &str, generation: u64) -> bool {
        let mut rows = self.rows.lock().unwrap();
        match rows.iter_mut().find(|l| {
            l.role_key == role_key && l.generation == generation && l.state == LeaseState::Active
        }) {
            Some(l) => {
                l.state = LeaseState::Vacant;
                true
            }
            None => false,
        }
    }

    fn retire(&self, role_key: &str, generation: u64) -> Res<Lease> {
        let mut rows = self.rows.lock().unwrap();
        match rows.iter_mut().find(|l| {
            l.role_key == role_key && l.generation == generation && l.state == LeaseState::Active
        }) {
            Some(l) => {
                l.state = LeaseState::Retired;
                Ok(l.clone())
            }
            None => refuse(
                "LSE-3",
                &format!("{role_key} generation {generation} is not active"),
                "rolekit status",
            ),
        }
    }
}

#[derive(Default)]
pub struct MemMessages {
    rows: Mutex<Vec<Message>>,
}

impl MemMessages {
    pub fn new() -> MemMessages {
        MemMessages::default()
    }
}

impl MessageStore for MemMessages {
    fn enqueue(&self, mut m: Message) -> Message {
        let mut rows = self.rows.lock().unwrap();
        m.id = rows.len() as u64 + 1;
        m.status = MsgStatus::Queued;
        rows.push(m.clone());
        m
    }

    fn get(&self, id: u64) -> Option<Message> {
        self.rows
            .lock()
            .unwrap()
            .iter()
            .find(|m| m.id == id)
            .cloned()
    }

    fn open_for(&self, to_role: &str) -> Vec<Message> {
        let rows = self.rows.lock().unwrap();
        rows.iter()
            .filter(|m| {
                m.to_role == to_role && matches!(m.status, MsgStatus::Queued | MsgStatus::Delivered)
            })
            .cloned()
            .collect()
    }

    fn mark_delivered(&self, m: &Message, _to: &Lease) {
        if let Some(m) = self
            .rows
            .lock()
            .unwrap()
            .iter_mut()
            .find(|r| r.id == m.id && r.status == MsgStatus::Queued)
        {
            m.status = MsgStatus::Delivered;
        }
    }

    fn ack(&self, id: u64) {
        if let Some(m) = self
            .rows
            .lock()
            .unwrap()
            .iter_mut()
            .find(|m| m.id == id && m.status == MsgStatus::Delivered)
        {
            m.status = MsgStatus::Acked;
        }
    }

    fn has_report_from(&self, from_role: &str, generation: u64) -> bool {
        self.rows.lock().unwrap().iter().any(|m| {
            m.kind == "report"
                && m.from_role == from_role
                && m.generation == generation
                && m.report_state.as_deref() == Some("DONE")
        })
    }
}
