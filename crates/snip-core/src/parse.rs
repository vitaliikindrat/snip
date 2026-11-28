//! Argument formats (durations, times, dates) and the few text formats the
//! CLI and TUI share.

use crate::{cal::Cal, Error, Result};
use jiff::{civil::Date, tz::TimeZone, Timestamp};

fn bad_duration(s: &str) -> Error {
    Error::user("invalid_duration", format!("invalid duration {s:?} (examples: 40m, 1h30m, 90s)"))
}

/// `40m`, `1h30m`, `90s`, `2d` to milliseconds.
pub fn duration(s: &str) -> Result<i64> {
    let text = s.trim();
    let mut total: i64 = 0;
    let mut digits = String::new();
    let mut units = 0;
    for c in text.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else if c.is_whitespace() {
            continue;
        } else {
            let n: i64 = digits.parse().map_err(|_| bad_duration(s))?;
            digits.clear();
            let unit = match c {
                'd' => 86_400_000,
                'h' => 3_600_000,
                'm' => 60_000,
                's' => 1_000,
                _ => return Err(bad_duration(s)),
            };
            total = n.checked_mul(unit).and_then(|v| total.checked_add(v)).ok_or_else(|| bad_duration(s))?;
            units += 1;
        }
    }
    if units == 0 || !digits.is_empty() {
        return Err(bad_duration(s));
    }
    Ok(total)
}

/// `04:00` to minutes after midnight.
pub fn hhmm(s: &str) -> Result<i64> {
    let (h, m, sec) = clock_parts(s)?;
    if sec != 0 {
        return Err(Error::user("invalid_time", format!("invalid time {s:?} (expected HH:MM)")));
    }
    Ok(h * 60 + m)
}

fn clock_parts(s: &str) -> Result<(i64, i64, i64)> {
    let bad = || Error::user("invalid_time", format!("invalid time {s:?} (expected HH:MM)"));
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return Err(bad());
    }
    let num = |p: &str| p.parse::<i64>().map_err(|_| bad());
    let (h, m) = (num(parts[0])?, num(parts[1])?);
    let sec = if parts.len() == 3 { num(parts[2])? } else { 0 };
    if !(0..24).contains(&h) || !(0..60).contains(&m) || !(0..60).contains(&sec) {
        return Err(bad());
    }
    Ok((h, m, sec))
}

fn civil_date(s: &str) -> Result<Date> {
    s.parse::<Date>().map_err(|_| Error::user("invalid_time", format!("invalid date {s:?} (expected YYYY-MM-DD)")))
}

fn at(date: Date, clock: &str, tz: &TimeZone) -> Result<i64> {
    let (h, m, s) = clock_parts(clock)?;
    let zoned = date.at(h as i8, m as i8, s as i8, 0).to_zoned_datetime(tz.clone())?;
    Ok(zoned.timestamp().as_millisecond())
}

/// A point in time: `14:30`, `yesterday 22:00`, `2026-11-27T22:00`,
/// `2026-11-27`, `now`, or a relative `-40m`.
pub fn time(s: &str, now: i64, tz: &TimeZone) -> Result<i64> {
    let text = s.trim();
    if text.eq_ignore_ascii_case("now") {
        return Ok(now);
    }
    if let Some(rest) = text.strip_prefix('-') {
        return Ok(now - duration(rest)?);
    }
    let today = Timestamp::from_millisecond(now)?.to_zoned_datetime(tz.clone()).date();
    if let Some((day, clock)) = text.split_once([' ', 'T']) {
        let date = match day.to_lowercase().as_str() {
            "today" => today,
            "yesterday" => today.yesterday()?,
            _ => civil_date(day)?,
        };
        return at(date, clock.trim(), tz);
    }
    if text.contains(':') {
        return at(today, text, tz);
    }
    match text.to_lowercase().as_str() {
        "today" => at(today, "00:00", tz),
        "yesterday" => at(today.yesterday()?, "00:00", tz),
        _ => at(civil_date(text)?, "00:00", tz),
    }
}

/// A logical day: `2026-11-27`, `today`, `yesterday`.
pub fn date(s: &str, now: i64, cal: &Cal) -> Result<Date> {
    let today = cal.date_of(now);
    match s.trim().to_lowercase().as_str() {
        "today" => Ok(today),
        "yesterday" => Ok(today.yesterday()?),
        other => civil_date(other),
    }
}

/// RFC 3339 with the local offset, as every JSON timestamp is written.
pub fn rfc3339(ms: i64, tz: &TimeZone) -> String {
    match Timestamp::from_millisecond(ms) {
        Ok(ts) => ts.to_zoned_datetime(tz.clone()).strftime("%Y-%m-%dT%H:%M:%S%:z").to_string(),
        Err(_) => String::new(),
    }
}

pub fn local(ms: i64, tz: &TimeZone, format: &str) -> String {
    match Timestamp::from_millisecond(ms) {
        Ok(ts) => ts.to_zoned_datetime(tz.clone()).strftime(format).to_string(),
        Err(_) => String::new(),
    }
}

/// `42:10`, `1:02:10`: a running clock.
pub fn clock(seconds: i64) -> String {
    let s = seconds.max(0);
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

/// `1h 05m`, `42m`, `30s`: a total.
pub fn human(seconds: i64) -> String {
    let s = seconds.max(0);
    if s >= 3600 {
        format!("{}h {:02}m", s / 3600, s / 60 % 60)
    } else if s >= 60 {
        format!("{}m", s / 60)
    } else {
        format!("{s}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration("40m").unwrap(), 2_400_000);
        assert_eq!(duration("1h30m").unwrap(), 5_400_000);
        assert_eq!(duration("90s").unwrap(), 90_000);
        assert!(duration("").is_err());
        assert!(duration("40").is_err());
        assert!(duration("4x").is_err());
    }

    #[test]
    fn times() {
        let tz = TimeZone::fixed(jiff::tz::offset(2));
        // 2026-11-28T10:00:00+02:00
        let now = "2026-11-28T08:00:00Z".parse::<Timestamp>().unwrap().as_millisecond();
        assert_eq!(rfc3339(now, &tz), "2026-11-28T10:00:00+02:00");
        assert_eq!(rfc3339(time("09:30", now, &tz).unwrap(), &tz), "2026-11-28T09:30:00+02:00");
        assert_eq!(rfc3339(time("yesterday 22:00", now, &tz).unwrap(), &tz), "2026-11-27T22:00:00+02:00");
        assert_eq!(rfc3339(time("2026-11-27T22:00", now, &tz).unwrap(), &tz), "2026-11-27T22:00:00+02:00");
        assert_eq!(rfc3339(time("2026-11-01", now, &tz).unwrap(), &tz), "2026-11-01T00:00:00+02:00");
        assert_eq!(time("-40m", now, &tz).unwrap(), now - 2_400_000);
        assert!(time("25:00", now, &tz).is_err());
        assert!(time("soon", now, &tz).is_err());
    }

    #[test]
    fn formats() {
        assert_eq!(clock(2530), "42:10");
        assert_eq!(clock(3730), "1:02:10");
        assert_eq!(human(3900), "1h 05m");
        assert_eq!(human(2520), "42m");
    }
}
