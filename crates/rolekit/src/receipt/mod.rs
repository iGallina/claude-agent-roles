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

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::PendingApproval => "pending_approval",
            Status::Approved => "approved",
            Status::Sending => "sending",
            Status::Sent => "sent",
            Status::Uncertain => "uncertain",
        }
    }

    pub fn parse(text: &str) -> Option<Status> {
        [
            Status::PendingApproval,
            Status::Approved,
            Status::Sending,
            Status::Sent,
            Status::Uncertain,
        ]
        .into_iter()
        .find(|s| s.as_str() == text)
    }
}

/// The one outward state machine (OUT-1 to OUT-3). The CLI and `Receipt` both read this table.
/// `Sending` never goes back to `Approved`: a row that has met the channel is never sent again.
pub fn allowed(from: Status, to: Status) -> bool {
    use Status::*;
    matches!(
        (from, to),
        (PendingApproval, Approved)
            | (PendingApproval, PendingApproval)
            | (Approved, PendingApproval)
            | (Approved, Sending)
            | (Sending, Sent)
            | (Sending, Uncertain)
            | (Uncertain, Sent)
            | (Uncertain, PendingApproval)
    )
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

    /// Approve the exact payload hash and source revision.
    pub fn approve(&mut self, payload: &str, revision: &str) -> bool {
        if self.status != Status::PendingApproval
            || payload_hash(payload) != self.payload_hash
            || payload != self.payload
            || revision != self.source_revision
        {
            return false;
        }
        self.status = Status::Approved;
        true
    }

    /// Record a new source-thread revision (OUT-1). An approved or pending receipt returns to
    /// `PendingApproval` and must be approved again; rows past approval cannot change revision.
    pub fn update_revision(&mut self, revision: &str) -> bool {
        if !matches!(self.status, Status::PendingApproval | Status::Approved)
            || !allowed(self.status, Status::PendingApproval)
        {
            return false;
        }
        self.source_revision = revision.to_owned();
        self.status = Status::PendingApproval;
        self.readback = None;
        true
    }

    /// Send once. A failed send or read-back makes delivery uncertain and raises one alarm. An
    /// empty read-back leaves the row `sending`.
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
        if channel.send(&self.payload).is_ok() {
            match probe.read_back(&self.payload) {
                Ok(Some(readback)) => {
                    self.readback = Some(readback);
                    self.status = Status::Sent;
                    return;
                }
                // No read-back yet: the row stays `sending` until a later channel read.
                Ok(None) => return,
                Err(_) => {}
            }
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
mod outward {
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
    struct TimeoutProbe;
    impl Probe for TimeoutProbe {
        fn read_back(&mut self, _: &str) -> Result<Option<String>, String> {
            Err("probe timed out".into())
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
        assert!(receipt.approve("hello", "rev-1"));
        assert_eq!(receipt.status, Status::Approved);

        assert!(receipt.update_revision("rev-2"));
        assert_eq!(receipt.status, Status::PendingApproval);
        assert_eq!(receipt.source_revision, "rev-2");

        // Stale revision approval is refused and sending does nothing before re-approval.
        assert!(!receipt.approve("hello", "rev-1"));
        let mut channel = FakeChannel::default();
        receipt.send_once(
            &mut channel,
            &mut FakeProbe(Some("msg-1".into())),
            &mut FakeAlarm::default(),
        );
        assert_eq!(channel.sends, 0);
        assert_eq!(receipt.status, Status::PendingApproval);

        assert!(receipt.approve("hello", "rev-2"));
        assert_eq!(receipt.status, Status::Approved);
    }

    #[test]
    fn update_revision_refuses_rows_past_approval() {
        let mut sending = Receipt::new("r1", "chat", "hello", "rev-1");
        assert!(sending.approve("hello", "rev-1"));
        sending.send_once(
            &mut FakeChannel::default(),
            &mut FakeProbe(None),
            &mut FakeAlarm::default(),
        );
        assert_eq!(sending.status, Status::Sending);
        assert!(!sending.update_revision("rev-2"));
        assert_eq!(sending.status, Status::Sending);

        let mut uncertain = Receipt::new("r2", "chat", "hello", "rev-1");
        assert!(uncertain.approve("hello", "rev-1"));
        uncertain.send_once(
            &mut FakeChannel::default(),
            &mut TimeoutProbe,
            &mut FakeAlarm::default(),
        );
        assert_eq!(uncertain.status, Status::Uncertain);
        assert!(!uncertain.update_revision("rev-2"));
        assert_eq!(uncertain.status, Status::Uncertain);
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
        let mut probe = TimeoutProbe;
        let mut alarm = FakeAlarm::default();
        receipt.send_once(&mut channel, &mut probe, &mut alarm);
        for _ in 0..3 {
            receipt.tick(&mut channel, &mut probe, &mut alarm);
        }
        assert_eq!(receipt.status, Status::Uncertain);
        assert_eq!(channel.sends, 1);
        assert_eq!(alarm.0, 1);
    }

    #[test]
    fn table_has_no_way_back_to_approved_after_the_channel() {
        use Status::*;
        for from in [Sending, Sent, Uncertain] {
            assert!(!allowed(from, Approved));
        }
        assert!(!allowed(Sending, PendingApproval));
        assert!(allowed(Uncertain, Sent));
    }

    #[test]
    fn empty_read_back_leaves_the_row_sending() {
        let mut receipt = Receipt::new("r1", "chat", "hello", "rev-1");
        assert!(receipt.approve("hello", "rev-1"));
        receipt.send_once(
            &mut FakeChannel::default(),
            &mut FakeProbe(None),
            &mut FakeAlarm::default(),
        );
        assert_eq!(receipt.status, Status::Sending);
    }

    #[test]
    fn a_sent_receipt_cannot_be_approved_again() {
        let mut receipt = Receipt::new("r1", "chat", "hello", "rev-1");
        assert!(receipt.approve("hello", "rev-1"));
        receipt.send_once(
            &mut FakeChannel::default(),
            &mut FakeProbe(Some("m".into())),
            &mut FakeAlarm::default(),
        );
        assert!(!receipt.approve("hello", "rev-1"));
        assert_eq!(receipt.status, Status::Sent);
    }
}
