//! Outward delivery state. A channel probe must read back a permalink or message id.

pub mod cli;

use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    PendingApproval,
    Approved,
    Sending,
    Sent,
    Uncertain,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Receipt {
    pub id: String,
    pub channel: String,
    pub payload: String,
    pub source_revision: String,
    pub payload_hash: String,
    pub status: Status,
    pub readback: Option<String>,
    alarmed: bool,
}

pub trait SendChannel {
    fn send(&mut self, payload: &str) -> Result<(), String>;
}

pub trait Probe {
    fn read_back(&mut self, payload: &str) -> Result<Option<String>, String>;
}

pub trait Alarm {
    fn raise(&mut self, receipt_id: &str);
}

impl Receipt {
    pub fn new(
        id: impl Into<String>,
        channel: impl Into<String>,
        payload: impl Into<String>,
        source_revision: impl Into<String>,
    ) -> Self {
        let payload = payload.into();
        let source_revision = source_revision.into();
        let payload_hash = payload_hash(&payload);
        Self {
            id: id.into(),
            channel: channel.into(),
            payload,
            source_revision,
            payload_hash,
            status: Status::PendingApproval,
            readback: None,
            alarmed: false,
        }
    }

    /// Approve the exact payload hash and source revision. A revision change clears approval.
    pub fn approve(&mut self, payload: &str, revision: &str) -> bool {
        if self.status == Status::Uncertain
            || payload_hash(payload) != self.payload_hash
            || payload != self.payload
        {
            return false;
        }
        if revision != self.source_revision {
            self.source_revision = revision.to_owned();
            self.status = Status::PendingApproval;
            self.readback = None;
            return false;
        }
        self.status = Status::Approved;
        true
    }

    /// Send once. An absent or failed read-back makes delivery uncertain and raises one alarm.
    pub fn send_once<C: SendChannel, P: Probe, A: Alarm>(
        &mut self,
        channel: &mut C,
        probe: &mut P,
        alarm: &mut A,
    ) {
        if self.status != Status::Approved {
            return;
        }
        self.status = Status::Sending;
        if channel.send(&self.payload).is_ok()
            && let Ok(Some(readback)) = probe.read_back(&self.payload)
        {
            self.readback = Some(readback);
            self.status = Status::Sent;
            return;
        }
        self.status = Status::Uncertain;
        if !self.alarmed {
            alarm.raise(&self.id);
            self.alarmed = true;
        }
    }

    /// Tick never retries. An operator must reconcile an uncertain receipt.
    pub fn tick<C: SendChannel, P: Probe, A: Alarm>(
        &mut self,
        channel: &mut C,
        probe: &mut P,
        alarm: &mut A,
    ) {
        self.send_once(channel, probe, alarm);
    }
}

pub(crate) fn payload_hash(payload: &str) -> String {
    let hash = Sha256::digest(payload.as_bytes());
    format!("sha256:{hash:x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeChannel {
        sends: usize,
    }
    impl SendChannel for FakeChannel {
        fn send(&mut self, _: &str) -> Result<(), String> {
            self.sends += 1;
            Ok(())
        }
    }
    struct FakeProbe(Option<String>);
    impl Probe for FakeProbe {
        fn read_back(&mut self, _: &str) -> Result<Option<String>, String> {
            Ok(self.0.take())
        }
    }
    #[derive(Default)]
    struct FakeAlarm(usize);
    impl Alarm for FakeAlarm {
        fn raise(&mut self, _: &str) {
            self.0 += 1;
        }
    }

    #[test]
    fn new_revision_needs_new_approval() {
        let mut receipt = Receipt::new("r1", "chat", "hello", "rev-1");
        assert!(!receipt.approve("hello", "rev-2"));
        assert_eq!(receipt.status, Status::PendingApproval);
        assert!(receipt.approve("hello", "rev-2"));
    }

    #[test]
    fn sent_needs_read_back() {
        let mut receipt = Receipt::new("r1", "chat", "hello", "rev-1");
        assert!(receipt.approve("hello", "rev-1"));
        receipt.send_once(
            &mut FakeChannel::default(),
            &mut FakeProbe(Some("msg-1".into())),
            &mut FakeAlarm::default(),
        );
        assert_eq!(receipt.status, Status::Sent);
        assert_eq!(receipt.readback.as_deref(), Some("msg-1"));
    }

    #[test]
    fn uncertain_raises_once_and_never_replays_on_three_ticks() {
        let mut receipt = Receipt::new("r1", "chat", "hello", "rev-1");
        assert!(receipt.approve("hello", "rev-1"));
        let mut channel = FakeChannel::default();
        let mut probe = FakeProbe(None);
        let mut alarm = FakeAlarm::default();
        receipt.send_once(&mut channel, &mut probe, &mut alarm);
        for _ in 0..3 {
            receipt.tick(&mut channel, &mut probe, &mut alarm);
        }
        assert_eq!(receipt.status, Status::Uncertain);
        assert_eq!(channel.sends, 1);
        assert_eq!(alarm.0, 1);
    }
}
