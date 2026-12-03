//! key grammar of SPEC Section 3: `<role>` and `<role>+<label>...`, labels of `[a-z0-9-]`.
//! Full match, lowercase, no spaces, `+` allowed inside the area. A slash is refused (KEY-3).
use rolekit::key::{Key, parse};

fn ok(s: &str) -> Key {
    parse(s).unwrap_or_else(|e| panic!("{s:?} should parse: {e}"))
}
fn bad(s: &str) {
    assert!(parse(s).is_err(), "{s:?} should be rejected");
}

#[test]
fn plain_role() {
    let k = ok("chief-of-staff");
    assert_eq!((k.role.as_str(), k.area), ("chief-of-staff", None));
}

#[test]
fn role_with_area() {
    let k = ok("account-manager+client-a");
    assert_eq!(k.area.as_deref(), Some("client-a"));
    assert_eq!(k.to_string(), "account-manager+client-a");
}

#[test]
fn plus_is_allowed_inside_the_area() {
    assert_eq!(
        ok("project-manager+team-x+sub-y").area.as_deref(),
        Some("team-x+sub-y")
    );
}

/// Valid and invalid keys (the `role:`/`area:` prefixes are not part of the key: the key itself is `<role>+<area>`).
#[test]
fn valid_cases() {
    for s in [
        "project-manager",
        "project-manager+project-x",
        "account-manager+client-b+team-x",
        "chief-of-staff",
        "a1+x-y-z",
        "1abc",
        "project-manager+team-x",
    ] {
        ok(s);
    }
    assert_eq!(
        ok("account-manager+client-b+team-x").area.as_deref(),
        Some("client-b+team-x")
    );
}

#[test]
fn invalid_cases() {
    for s in [
        "pm+",
        "+x",
        "Project-Manager",
        "ROLE",
        "pm+finance ",
        "p/m+x",
        "é",
        "pm+a++b",
        "pm+a+",
        "pm+-a",
        "pm+a+-b",
        "pm+.a",
        "pm+a+_b",
        "pm+Finance",
        "pm +x",
        "pm\n",
        "pm+x:y",
    ] {
        bad(s);
    }
}

#[test]
fn a_slash_key_is_refused_by_key_3() {
    let e = parse("task-worker/fix-race").unwrap_err();
    assert!(e.contains("KEY-3"), "{e}");
    assert_eq!(
        ok("task-worker+fix-race").to_string(),
        "task-worker+fix-race"
    );
}

#[test]
fn rejects_bad_keys() {
    for s in [
        "",
        "+",
        "+area",
        "role+",
        "role+ ",
        "role+bad area",
        "Role",
        "role+Area",
        "role/Task",
        "role/",
        "/task",
        "role/two words",
        "ro le",
        " role",
        "role ",
        "role\n",
        "role+area\n",
        "role+area\t",
        "role+a/b",
        "role/a+b",
        "role//x",
        "-role",
        "role_x",
        "role+area!",
        "role+@",
        "role\0",
    ] {
        bad(s);
    }
}

#[test]
fn trailing_newline_is_not_trimmed() {
    bad("chief-of-staff\n");
    bad("account-manager+client-a\n");
}

/// The role is the text before the FIRST `+`; the area is everything after it and may hold
/// further `+` characters.
#[test]
fn first_plus_splits_role_from_area() {
    let k = ok("account-manager+client-b+team-x");
    assert_eq!(k.role, "account-manager");
    assert_eq!(k.area.as_deref(), Some("client-b+team-x"));
    assert_eq!(k.to_string(), "account-manager+client-b+team-x");
    assert_eq!(
        k.labels(),
        vec!["role=account-manager", "area=client-b+team-x"]
    );
}
