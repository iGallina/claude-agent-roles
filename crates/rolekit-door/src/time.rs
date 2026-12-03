use crate::DoorError;

const SECONDS_PER_DAY: i64 = 86_400;

/// Parse an RFC 3339 timestamp, add 24 hours, and format as UTC (`YYYY-MM-DDTHH:MM:SS[.frac]Z`).
pub(crate) fn add_24h_utc(input: &str) -> Result<String, DoorError> {
    let invalid = || DoorError::InvalidTimestamp(input.to_string());
    let bytes = input.as_bytes();

    // Minimum length: "YYYY-MM-DDTHH:MM:SSZ" (20 bytes), ASCII only (F-50).
    if !input.is_ascii() || bytes.len() < 20 {
        return Err(invalid());
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return Err(invalid());
    }

    let year = parse_u32(&input[0..4]).ok_or_else(invalid)? as i64;
    let month = parse_u32(&input[5..7]).ok_or_else(invalid)?;
    let day = parse_u32(&input[8..10]).ok_or_else(invalid)?;
    let hour = parse_u32(&input[11..13]).ok_or_else(invalid)?;
    let minute = parse_u32(&input[14..16]).ok_or_else(invalid)?;
    let second = parse_u32(&input[17..19]).ok_or_else(invalid)?;

    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return Err(invalid());
    }

    let rest = &input[19..];
    let (frac, tz) = if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len == 0 {
            return Err(invalid());
        }
        (&rest[..1 + digits_len], &after_dot[digits_len..])
    } else {
        ("", rest)
    };

    let offset_secs = parse_tz_offset(tz).ok_or_else(invalid)?;

    let days = days_from_civil(year, month, day);
    let unix_secs = days
        .checked_mul(SECONDS_PER_DAY)
        .and_then(|s| {
            s.checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))
        })
        .and_then(|s| s.checked_sub(offset_secs))
        .and_then(|s| s.checked_add(SECONDS_PER_DAY))
        .ok_or_else(invalid)?;

    let out_days = unix_secs.div_euclid(SECONDS_PER_DAY);
    let secs_of_day = unix_secs.rem_euclid(SECONDS_PER_DAY) as u32;
    let (out_year, out_month, out_day) = civil_from_days(out_days);
    if !(0..=9999).contains(&out_year) {
        return Err(invalid());
    }

    let out_hour = secs_of_day / 3600;
    let out_minute = (secs_of_day % 3600) / 60;
    let out_second = secs_of_day % 60;

    Ok(format!(
        "{out_year:04}-{out_month:02}-{out_day:02}T{out_hour:02}:{out_minute:02}:{out_second:02}{frac}Z"
    ))
}

fn parse_u32(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok()
}

fn parse_tz_offset(tz: &str) -> Option<i64> {
    if !tz.is_ascii() {
        return None;
    }
    if tz == "Z" || tz == "z" {
        return Some(0);
    }
    let bytes = tz.as_bytes();
    if bytes.len() != 6 || bytes[3] != b':' {
        return None;
    }
    let sign = match bytes[0] {
        b'+' => 1_i64,
        b'-' => -1_i64,
        _ => return None,
    };
    let hours = parse_u32(&tz[1..3])?;
    let minutes = parse_u32(&tz[4..6])?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (i64::from(hours) * 3600 + i64::from(minutes) * 60))
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Howard Hinnant's days-to-civil algorithm (inverse of `days_from_civil`).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}
