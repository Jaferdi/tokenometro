//! Python datetime equivalents: fromisoformat + astimezone(), local now/today, formatting.

use chrono::{
    DateTime, Datelike, Duration, FixedOffset, Local, LocalResult, NaiveDate, NaiveDateTime,
    TimeZone, Utc,
};
use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

fn iso_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^([0-9]{4})-([0-9]{2})-([0-9]{2})(?:[T ]([0-9]{2}):([0-9]{2})(?::([0-9]{2})(?:[.,]([0-9]+))?)?)?(Z|[+-][0-9]{2}:?[0-9]{2})?$",
        )
        .unwrap()
    })
}

enum IsoParsed {
    Naive(NaiveDateTime),
    Aware(DateTime<FixedOffset>),
}

fn parse_iso_parts(s: &str) -> Option<IsoParsed> {
    let caps = iso_re().captures(s)?;
    let num =
        |i: usize| -> Option<i64> { caps.get(i).and_then(|m| m.as_str().parse::<i64>().ok()) };
    let y = num(1)? as i32;
    let mo = num(2)? as u32;
    let d = num(3)? as u32;
    let date = NaiveDate::from_ymd_opt(y, mo, d)?;
    let (h, mi, sec, micro) = if caps.get(4).is_some() {
        let h: u32 = num(4)? as u32;
        let mi: u32 = num(5)? as u32;
        let se: u32 = caps
            .get(6)
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(0);
        let frac = caps.get(7).map(|m| m.as_str()).unwrap_or("");
        let micros: u32 = if frac.is_empty() {
            0
        } else {
            let mut digits: String = frac.chars().take(6).collect();
            while digits.len() < 6 {
                digits.push('0');
            }
            digits.parse().unwrap_or(0)
        };
        (h, mi, se, micros)
    } else {
        (0, 0, 0, 0)
    };
    let time = chrono::NaiveTime::from_hms_micro_opt(h, mi, sec, micro)?;
    let ndt = NaiveDateTime::new(date, time);
    if let Some(tzs) = caps.get(8) {
        let tzs = tzs.as_str();
        let (sign, body) = if let Some(rest) = tzs.strip_prefix('+') {
            (1i32, rest)
        } else if let Some(rest) = tzs.strip_prefix('-') {
            (-1i32, rest)
        } else {
            (1, "00:00")
        };
        let (oh, om) = if let Some((a, b)) = body.split_once(':') {
            (a.parse::<i32>().ok()?, b.parse::<i32>().ok()?)
        } else if body.len() == 4 {
            (
                body[..2].parse::<i32>().ok()?,
                body[2..].parse::<i32>().ok()?,
            )
        } else {
            (0, 0)
        };
        let off = FixedOffset::east_opt(sign * (oh * 3600 + om * 60))?;
        let dt = off.from_local_datetime(&ndt).single()?;
        Some(IsoParsed::Aware(dt))
    } else {
        Some(IsoParsed::Naive(ndt))
    }
}

/// On Windows Python's C runtime honours the TZ variable with MSVCRT's POSIX rules (an IANA name such as
/// "Europe/Madrid" is read as a name with no offset, i.e. UTC); chrono::Local ignores TZ there, so we do the same.
fn windows_tz() -> Option<FixedOffset> {
    if !cfg!(windows) {
        return None;
    }
    let tz = std::env::var("TZ").ok()?;
    if tz.is_empty() {
        return None;
    }
    let b = tz.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_alphabetic() {
        i += 1;
    }
    // an IANA name is not an offset the C rules understand: the system zone is the right one
    let has_offset = i < b.len() && (b[i] == b'+' || b[i] == b'-' || b[i].is_ascii_digit());
    if !has_offset && !matches!(tz.as_str(), "UTC" | "GMT") {
        return None;
    }
    let mut west_minutes: i32 = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-' || b[i].is_ascii_digit()) {
        let mut sign = 1i32;
        if b[i] == b'+' {
            i += 1;
        } else if b[i] == b'-' {
            sign = -1;
            i += 1;
        }
        let mut parts = [0i32; 3];
        let mut p = 0;
        while p < 3 && i < b.len() && b[i].is_ascii_digit() {
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            parts[p] = tz[start..i].parse::<i32>().unwrap_or(0);
            p += 1;
            if i < b.len() && b[i] == b':' {
                i += 1;
            } else {
                break;
            }
        }
        west_minutes = sign * (parts[0] * 60 + parts[1] + parts[2] / 60);
    }
    FixedOffset::east_opt(-west_minutes * 60).or_else(|| FixedOffset::east_opt(0))
}

fn local_from_naive(ndt: NaiveDateTime) -> Option<DateTime<FixedOffset>> {
    if let Some(off) = windows_tz() {
        return off.from_local_datetime(&ndt).single();
    }
    match Local.from_local_datetime(&ndt) {
        LocalResult::Single(dt) => Some(dt.fixed_offset()),
        LocalResult::Ambiguous(a, b) => Some(a.min(b).fixed_offset()),
        LocalResult::None => {
            // Nonexistent local time (DST spring-forward gap). Python's astimezone() normalises it
            // forward by the gap: 02:30 in a 02:00->03:00 gap becomes 03:30 at the new offset.
            let mut probe = ndt;
            for _ in 0..(48 * 60) {
                probe += Duration::minutes(1);
                if let LocalResult::Single(dt) = Local.from_local_datetime(&probe) {
                    let post = *dt.offset();
                    let guess_utc = ndt.and_utc().timestamp() - post.local_minus_utc() as i64;
                    let pre = Local
                        .timestamp_opt(guess_utc, 0)
                        .single()
                        .map(|x| *x.offset())
                        .unwrap_or(post);
                    let shift = (post.local_minus_utc()) - (pre.local_minus_utc());
                    let shifted = ndt + Duration::seconds(shift as i64);
                    if let LocalResult::Single(dt2) = Local.from_local_datetime(&shifted) {
                        return Some(dt2.fixed_offset());
                    }
                    return post.from_local_datetime(&shifted).single();
                }
            }
            None
        }
    }
}

/// local(ts): datetime.fromisoformat(ts.replace("Z", "+00:00")).astimezone(); None if unreadable.
pub fn local(ts: &Value) -> Option<DateTime<FixedOffset>> {
    let s = match ts {
        Value::String(s) => s,
        _ => return None,
    };
    let s = s.replace('Z', "+00:00");
    match parse_iso_parts(&s)? {
        IsoParsed::Naive(ndt) => local_from_naive(ndt),
        IsoParsed::Aware(dt) => Some(to_local(dt)),
    }
}

/// datetime.astimezone(): convert an aware datetime to the system local timezone.
pub fn to_local(dt: DateTime<FixedOffset>) -> DateTime<FixedOffset> {
    if let Some(off) = windows_tz() {
        return dt.with_timezone(&off);
    }
    dt.with_timezone(&Local).fixed_offset()
}

pub fn now_local() -> DateTime<FixedOffset> {
    if let Some(off) = windows_tz() {
        return Utc::now().with_timezone(&off);
    }
    Local::now().fixed_offset()
}

/// For plan_info: fromisoformat(lim["resetsAt"].replace("Z", "+00:00")), naive assumed UTC;
/// the original tzinfo/offset is kept (Python formats iso(reset) with that offset).
pub fn parse_iso_keep_offset(s: &str) -> Option<DateTime<FixedOffset>> {
    let s = s.replace('Z', "+00:00");
    match parse_iso_parts(&s)? {
        IsoParsed::Naive(ndt) => {
            let utc = FixedOffset::east_opt(0).unwrap();
            Some(utc.from_local_datetime(&ndt).single()?)
        }
        IsoParsed::Aware(dt) => Some(dt),
    }
}

pub fn local_naive_now() -> NaiveDateTime {
    now_local().naive_local()
}

pub fn today_local() -> NaiveDate {
    now_local().date_naive()
}

pub fn utc_now() -> DateTime<Utc> {
    Utc::now()
}

pub fn parse_date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// Python (aware - aware).total_seconds()
pub fn total_seconds(a: DateTime<FixedOffset>, b: DateTime<FixedOffset>) -> f64 {
    (a - b).num_microseconds().unwrap_or(0) as f64 / 1e6
}

pub fn fmt_dt(dt: &NaiveDateTime, fmt: &str) -> String {
    dt.format(fmt).to_string()
}

pub fn iso_week(d: NaiveDate) -> (i32, u32) {
    let w = d.iso_week();
    (w.year(), w.week())
}

pub fn weekday_mon0(d: NaiveDate) -> i64 {
    d.weekday().num_days_from_monday() as i64
}

pub fn days_between(a: NaiveDate, b: NaiveDate) -> i64 {
    (a - b).num_days()
}

pub fn add_days(d: NaiveDate, n: i64) -> NaiveDate {
    d + Duration::days(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn iso_forms() {
        let z = local(&json!("2026-01-15T10:20:30Z")).unwrap();
        let off = local(&json!("2026-01-15T11:20:30+01:00")).unwrap();
        assert_eq!(z.timestamp(), off.timestamp());
        let frac = local(&json!("2026-01-15T10:20:30.123456+02:00")).unwrap();
        assert_eq!(frac.timestamp_subsec_micros(), 123456);
        assert_eq!(frac.naive_utc().format("%H:%M:%S").to_string(), "08:20:30");
        let naive = local(&json!("2026-01-15T10:20:30")).unwrap();
        assert_eq!(
            naive.naive_local().format("%H:%M:%S").to_string(),
            "10:20:30"
        );
        assert!(local(&json!("garbage")).is_none());
        assert!(local(&json!("")).is_none());
        assert!(local(&json!(123)).is_none());
        assert!(local(&Value::Null).is_none());
        assert!(local(&json!("2026-01-15")).is_some());
    }
}
