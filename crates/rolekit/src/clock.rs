//! UTC timestamps without a date crate. `ROLEKIT_NOW` (RFC 3339) overrides the clock.
use crate::error::{ERR, Res, fail};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const NOW_VAR: &str = "ROLEKIT_NOW";

static SANDBOX: AtomicBool = AtomicBool::new(false);
static OVERRIDE: Mutex<Option<i64>> = Mutex::new(None);

/// GEN-5, GEN-2: `ROLEKIT_NOW` and the fault variables count only on a home that
/// `init --sandbox` made. The CLI calls this once, after the guard.
pub fn trust_env(sandbox: bool) {
    SANDBOX.store(sandbox, Ordering::SeqCst);
}

/// An environment variable of the test harness: its value on a sandbox home, else `None`.
pub fn sandbox_env(var: &str) -> Option<std::ffi::OsString> {
    SANDBOX
        .load(Ordering::SeqCst)
        .then(|| std::env::var_os(var))
        .flatten()
}

/// `tick --now <time>`: replaces the clock for the rest of this call.
pub fn set_now(secs: i64) {
    *OVERRIDE.lock().unwrap() = Some(secs);
}

/// Seconds since the epoch: `tick --now`, else `ROLEKIT_NOW` (sandbox home only), else the system clock.
pub fn now_secs() -> Res<i64> {
    if let Some(t) = *OVERRIDE.lock().unwrap() {
        return Ok(t);
    }
    match sandbox_env(NOW_VAR).map(|v| v.to_string_lossy().into_owned()) {
        Some(v) if !v.is_empty() => match parse_rfc3339(&v) {
            Some(s) => Ok(s),
            None => fail(ERR, format!("{NOW_VAR} is not an RFC 3339 time: {v:?}")),
        },
        _ => Ok(SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)),
    }
}

/// `now_secs` as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn now() -> Res<String> {
    now_secs().map(rfc3339)
}

/// `YYYY-MM-DDTHH:MM:SS` followed by `Z`, `±HHMM` or `±HH:MM` (`rfc3339` writes `Z`; the legacy rotation script
/// writes `%z`, e.g. `-0300`) to seconds since the epoch in UTC (UTC = local minus offset).
/// Anything else: `None`.
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20
        || [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')]
            .iter()
            .any(|&(i, c)| b[i] != c)
    {
        return None;
    }
    let n = |r: std::ops::Range<usize>| {
        s.get(r)
            .filter(|t| t.bytes().all(|c| c.is_ascii_digit()))
            .and_then(|t| t.parse::<i64>().ok())
    };
    let offset = match s.get(19..)? {
        "Z" => 0,
        z if z.len() == 5 || z.len() == 6 => {
            let sign = match z.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let colon = z.len() == 6;
            if colon && z.as_bytes()[3] != b':' {
                return None;
            }
            let (oh, om) = (n(20..22)?, n(if colon { 23..25 } else { 22..24 })?);
            if oh > 23 || om > 59 {
                return None;
            }
            sign * (oh * 3600 + om * 60)
        }
        _ => return None,
    };
    let (y, m, d, hh, mm, ss) = (
        n(0..4)?,
        n(5..7)?,
        n(8..10)?,
        n(11..13)?,
        n(14..16)?,
        n(17..19)?,
    );
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=12).contains(&m) || !(1..=dim).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // Hinnant's days-from-civil.
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) * 86_400 + hh * 3600 + mm * 60 + ss - offset)
}

/// Seconds since the epoch to `YYYY-MM-DDTHH:MM:SSZ` (Hinnant's civil-from-days).
pub fn rfc3339(secs: i64) -> String {
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::{parse_rfc3339, rfc3339};
    #[test]
    fn offsets_are_subtracted_to_reach_utc() {
        let utc = parse_rfc3339("2026-11-27T17:00:00Z");
        assert!(utc.is_some());
        assert_eq!(parse_rfc3339("2026-11-27T14:00:00-0300"), utc);
        assert_eq!(parse_rfc3339("2026-11-27T14:00:00-03:00"), utc);
        assert_eq!(parse_rfc3339("2026-11-27T19:30:00+0230"), utc);
        assert_eq!(parse_rfc3339("2026-11-27T17:00:00+00:00"), utc);
        for bad in [
            "2026-11-27T14:00:00-03",
            "2026-11-27T14:00:00-0360",
            "2026-11-27T14:00:00-2400",
            "2026-11-27T14:00:00 0300",
        ] {
            assert_eq!(parse_rfc3339(bad), None, "{bad}");
        }
    }

    #[test]
    fn impossible_days_are_rejected() {
        for bad in [
            "2026-02-31T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "2100-02-29T00:00:00Z",
            "2026-11-27T14:00:0é",
        ] {
            assert_eq!(parse_rfc3339(bad), None, "{bad}");
        }
        for ok in [
            "2024-02-29T00:00:00Z",
            "2000-02-29T00:00:00Z",
            "2026-02-28T00:00:00Z",
        ] {
            assert!(parse_rfc3339(ok).is_some(), "{ok}");
        }
    }

    #[test]
    fn known_instants() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_795_305_600 + 3661), "2026-11-22T01:01:01Z");
    }

    #[test]
    fn parse_is_the_inverse() {
        for t in [0, 951_782_400, 1_795_305_600 + 3661] {
            assert_eq!(super::parse_rfc3339(&rfc3339(t)), Some(t));
        }
        for bad in [
            "",
            "2026-11-22",
            "2026-13-22T00:00:00Z",
            "2026-11-22 00:00:00Z",
            "2026-11-2xT00:00:00Z",
        ] {
            assert_eq!(super::parse_rfc3339(bad), None, "{bad}");
        }
    }
}
