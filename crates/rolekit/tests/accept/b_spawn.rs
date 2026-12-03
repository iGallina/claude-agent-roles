use super::{Sandbox, drill};
use serde_json::{Value, json};
use std::process::Output;

const UNTIL: &str = "2026-01-31T13:00:00Z";

struct Admission {
    sandbox: Sandbox,
    caller: String,
    roster: Value,
}

impl Admission {
    fn new(caller: &str) -> Self {
        let sandbox = Sandbox::new();
        let caller = sandbox.bind(caller, "am");
        sandbox.sql("INSERT INTO pools(name,provider,account,scope,allowed_scopes,wip_limit,active_wip,updated_at)
            VALUES('build','provider-b','test','sandbox','[\"sandbox\"]',2,0,'2026-01-31T12:00:00Z'),
                  ('other','provider-a','test','sandbox','[\"sandbox\"]',2,0,'2026-01-31T12:00:00Z')");
        let roster = json!({
            "roles": {
                "pm": {"kind":"perennial","may_spawn":["worker"]},
                "worker": {"kind":"ephemeral","may_spawn":[],"provider":"provider-b","pool":"build",
                           "scope":"sandbox","options":{},"unattended":true,"permission_preset":"worker"},
                "am": {"kind":"perennial","may_spawn":["pm"]}
            },
            "provider_model_map":{"provider-b":{"options":[]},"provider-a":{"options":["extra"]}}
        });
        Self {
            sandbox,
            caller,
            roster,
        }
    }

    fn spawn(&self, role: &str) -> Output {
        std::fs::write(
            self.sandbox.home().join("roster.json"),
            self.roster.to_string(),
        )
        .unwrap();
        self.sandbox
            .command(&["spawn", "--role", role])
            .env("ROLEKIT_SESSION", &self.caller)
            .output()
            .unwrap()
    }

    fn refused(&self, role: &str, requirement: &str) -> String {
        let path = self.sandbox.home().join("fake-runner.json");
        let before = std::fs::read(&path).unwrap();
        let out = self.spawn(role);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(
            format!("{stdout}{}", String::from_utf8_lossy(&out.stderr)).contains(requirement),
            "{requirement}: {stdout}"
        );
        assert_eq!(
            std::fs::read(path).unwrap(),
            before,
            "refused spawn modified fake sessions"
        );
        stdout
    }
}

#[test]
#[ignore = "pending: spawn"]
fn spn_1_worker_cannot_spawn_worker() {
    Admission::new("worker+parent").refused("worker+child", "SPN-1");
}

#[test]
#[ignore = "pending: spawn"]
fn spn_2_pool_refuses_other_scope() {
    let admission = Admission::new("pm+review");
    admission
        .sandbox
        .sql("UPDATE pools SET allowed_scopes='[\"other\"]' WHERE name='build'");
    admission.refused("worker+build", "SPN-2");
}

#[test]
#[ignore = "pending: spawn"]
fn spn_3_provider_rejects_foreign_options() {
    let mut admission = Admission::new("pm+review");
    admission.roster["roles"]["worker"]["options"] = json!({"extra":true});
    admission.refused("worker+build", "SPN-3");
}

#[test]
#[ignore = "pending: spawn"]
fn spn_4_closed_pool_prints_deadline_without_fallback() {
    let admission = Admission::new("pm+review");
    admission.sandbox.sql(&format!(
        "UPDATE pools SET closed_until='{UNTIL}' WHERE name='build'"
    ));
    let out = admission.refused("worker+build", "SPN-4");
    assert!(out.contains(&format!("closed until {UNTIL}")), "{out}");
    assert_eq!(
        admission.sandbox.sql("SELECT sum(active_wip) FROM pools"),
        "0"
    );
}

#[test]
#[ignore = "pending: spawn"]
fn spn_5_unattended_role_needs_preset() {
    let mut admission = Admission::new("pm+review");
    admission.roster["roles"]["worker"]
        .as_object_mut()
        .unwrap()
        .remove("permission_preset");
    admission.refused("worker+build", "SPN-5");
}

#[test]
#[ignore = "pending: spawn"]
fn spn_6_full_pool_refuses_admission() {
    let admission = Admission::new("pm+review");
    admission
        .sandbox
        .sql("UPDATE pools SET active_wip=wip_limit WHERE name='build'");
    admission.refused("worker+build", "SPN-6");
}

#[test]
#[ignore = "pending: spawn"]
fn spn_7_admitted_child_carries_parent_origin_report_line_and_labels() {
    use rolekit::runner::{Fake, Runner};
    let admission = Admission::new("pm+review");
    let s = &admission.sandbox;
    let origin = json!({"who":"owner","at":"2026-01-31T11:00:00Z","verbatim":"Build the sample.","source":"order-37"});
    s.sql(&format!("INSERT INTO messages(kind,from_role,to_role,scope,generation,status,payload_path,origin,created_at)
            VALUES('delegate','am','pm+review','sandbox',1,'delivered','request.md','{origin}','2026-01-31T12:00:00Z')"));
    std::fs::write(s.home().join("request.md"), "Build the sample.").unwrap();
    let out = admission.spawn("worker+build");
    assert!(out.status.success(), "{out:?}");
    let fake = Fake::persisted(&s.home()).unwrap();
    let labels = [
        "role=worker+build",
        "spawned_by_role=pm+review",
        "scope=sandbox",
    ]
    .map(String::from);
    let ids = fake.list(&labels).unwrap();
    assert_eq!(ids.len(), 1);
    assert_eq!(
        s.sql(
            "SELECT spawned_by_role FROM leases WHERE role_key='worker+build' AND state='active'"
        ),
        "pm+review"
    );
    let brief = fake.inbox(&ids[0]).join("\n");
    assert!(brief.contains("rolekit report --status"), "{brief}");
    for field in ["who", "at", "verbatim", "source"] {
        assert!(
            brief.contains(origin[field].as_str().unwrap()),
            "{field}: {brief}"
        );
    }
}

#[test]
#[ignore = "pending: spawn"]
fn spn_8_parent_can_select_only_roles_in_may_spawn() {
    Admission::new("pm+review").refused("am+unlisted", "SPN-1");
}

#[test]
#[ignore = "pending: spawn"]
fn spn_1_to_7_spawn_gates_drill() {
    drill("spawn-gates");
}

#[test]
#[ignore = "pending: spawn"]
fn spn_4_closed_pool_drill() {
    drill("closed-pool");
}
