//! Lane A round 4 through the CLI: the prompt of a delegated child names its order row, so the child
//! can ack it and a rotation does not send a finished order again.
mod common;
use common::Box_;
use rolekit::runner::{Fake, Runner};
use rolekit::spawn::admit::FIXED_REPORT_LINE;

const OWNER: &str = "owner-desk";
const CHILD: &str = "task-worker+t1";

fn owner(b: &Box_) -> String {
    let id = Fake::persisted(b.path()).unwrap().spawn(&[]).unwrap();
    let r = b.run(&["set", OWNER, &id, "--name", "n", "--desc", "d"]);
    assert_eq!(r.code, 0, "{}", r.err);
    id
}

fn delegate(b: &Box_, owner: &str, text: &str) {
    let payload = b.path().join("order.md");
    std::fs::write(&payload, text).unwrap();
    let r = b.run_at(
        common::T0,
        &[
            "delegate",
            "--role",
            CHILD,
            "--payload",
            payload.to_str().unwrap(),
        ],
        &[("ROLEKIT_SESSION", owner)],
    );
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
}

/// The newest order: its row id and the prompt file it points at.
fn newest(b: &Box_) -> (i64, String) {
    let (id, path): (i64, String) = b
        .db()
        .query_row(
            "SELECT id, payload_path FROM messages WHERE kind='delegate' ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    (id, std::fs::read_to_string(path).unwrap())
}

fn assert_names_its_row(id: i64, prompt: &str) {
    let ack = format!("When the order is done, run:\nrolekit ack --id {id}\n");
    let at = prompt
        .find(&ack)
        .unwrap_or_else(|| panic!("no `{ack}` in\n{prompt}"));
    assert!(prompt.ends_with(FIXED_REPORT_LINE), "{prompt}");
    assert!(at < prompt.len() - FIXED_REPORT_LINE.len(), "{prompt}");
    assert_eq!(prompt.matches("rolekit ack --id").count(), 1, "{prompt}");
    assert_eq!(prompt.matches(FIXED_REPORT_LINE).count(), 1, "{prompt}");
}

fn child_session(b: &Box_) -> String {
    Fake::persisted(b.path())
        .unwrap()
        .list(&[format!("role={CHILD}")])
        .unwrap()
        .remove(0)
}

fn sent_to_generation_2(b: &Box_, row: i64) -> i64 {
    b.db()
        .query_row(
            "SELECT COUNT(*) FROM message_records WHERE message_id=?1 AND record='delivery' AND generation=2",
            [row],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn the_prompt_of_a_started_child_names_its_row_and_a_finished_order_is_not_sent_again() {
    let b = Box_::sandbox();
    let owner = owner(&b);
    delegate(&b, &owner, "do it");
    let (id, prompt) = newest(&b);
    assert_names_its_row(id, &prompt);

    let child = child_session(&b);
    let as_child = [("ROLEKIT_SESSION", child.as_str())];
    let r = b.run_at(common::T0, &["ack", "--id", &id.to_string()], &as_child);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let r = b.run_at(common::T0, &["report", "--status", "DONE"], &as_child);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    let r = b.run(&["rotate", "--role", CHILD]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert_eq!(sent_to_generation_2(&b, id), 0);
}

/// The control of the test above: an order with no ack goes to the new holder.
#[test]
fn an_order_with_no_ack_is_sent_to_the_new_holder() {
    let b = Box_::sandbox();
    let owner = owner(&b);
    delegate(&b, &owner, "do it");
    let (id, _) = newest(&b);
    b.db()
        .execute("UPDATE messages SET status='queued' WHERE id=?1", [id])
        .unwrap();
    let r = b.run(&["rotate", "--role", CHILD]);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert_eq!(sent_to_generation_2(&b, id), 1);
}

/// A child that is already live gets the same line, also when the sender's text ends with the
/// report line.
#[test]
fn the_prompt_for_a_live_child_names_its_row() {
    let b = Box_::sandbox();
    let owner = owner(&b);
    delegate(&b, &owner, "first");
    delegate(&b, &owner, &format!("second\n\n{FIXED_REPORT_LINE}"));
    let (id, prompt) = newest(&b);
    assert_names_its_row(id, &prompt);
}

/// A child that does not start leaves a gap in the row ids and nothing else.
#[test]
fn a_new_child_after_another_row_still_gets_its_own_row_id() {
    let b = Box_::sandbox();
    let owner = owner(&b);
    b.db()
        .execute_batch(
            "DELETE FROM sqlite_sequence WHERE name='messages';
             INSERT INTO sqlite_sequence(name, seq) VALUES ('messages', 40)",
        )
        .unwrap();
    delegate(&b, &owner, "do it");
    let (id, prompt) = newest(&b);
    assert_eq!(id, 41);
    assert_names_its_row(id, &prompt);
}
