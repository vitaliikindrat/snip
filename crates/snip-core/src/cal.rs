//! Logical days and weeks. A logical day runs from `day_start` to `day_start`
//! the next calendar day, in the device's timezone; local time is applied
//! only here, when bucketing and rendering.

use jiff::{
    civil::{Date, Weekday},
    tz::TimeZone,
    Timestamp, ToSpan,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct Cal {
    pub tz: TimeZone,
    pub day_start_min: i64,
    pub week_start: Weekday,
}

impl Cal {
    /// The logical day an instant belongs to.
    pub fn date_of(&self, ms: i64) -> Date {
        let ts = Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH);
        let zoned = ts.to_zoned_datetime(self.tz.clone());
        let minutes = zoned.hour() as i64 * 60 + zoned.minute() as i64;
        let date = zoned.date();
        if minutes < self.day_start_min {
            date.yesterday().unwrap_or(date)
        } else {
            date
        }
    }

    /// The instant a logical day starts.
    pub fn start_of(&self, date: Date) -> i64 {
        let at = date.at((self.day_start_min / 60) as i8, (self.day_start_min % 60) as i8, 0, 0);
        match at.to_zoned_datetime(self.tz.clone()) {
            Ok(zoned) => zoned.timestamp().as_millisecond(),
            Err(_) => 0,
        }
    }

    pub fn end_of(&self, date: Date) -> i64 {
        self.start_of(next(date))
    }

    /// The first day of the week a day is in.
    pub fn week_of(&self, date: Date) -> Date {
        let back = date.weekday().since(self.week_start) as i64;
        date.checked_sub(back.days()).unwrap_or(date)
    }

    /// Adds each span's time to the days it covers, splitting a span that
    /// crosses a day boundary at that instant.
    pub fn bucket(&self, spans: &[(i64, i64)], out: &mut BTreeMap<Date, i64>) {
        for &(start, end) in spans {
            let mut day = self.date_of(start);
            let mut cursor = start;
            while cursor < end {
                let boundary = self.end_of(day);
                // A boundary at or before the cursor would loop forever; it can
                // only come from a timezone database oddity.
                let stop = if boundary > cursor { end.min(boundary) } else { end };
                *out.entry(day).or_default() += stop - cursor;
                cursor = stop;
                day = next(day);
            }
        }
    }
}

pub fn next(date: Date) -> Date {
    date.tomorrow().unwrap_or(date)
}

pub fn prev(date: Date) -> Date {
    date.yesterday().unwrap_or(date)
}

pub fn add_days(date: Date, days: i64) -> Date {
    date.checked_add(days.days()).unwrap_or(date)
}

/// Sorts spans and merges the overlapping ones, so shared time counts once.
pub fn union(mut spans: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    spans.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn ms(s: &str) -> i64 {
        s.parse::<Timestamp>().unwrap().as_millisecond()
    }

    fn cal(offset: i8) -> Cal {
        Cal { tz: TimeZone::fixed(jiff::tz::offset(offset)), day_start_min: 240, week_start: Weekday::Monday }
    }

    #[test]
    fn late_night_belongs_to_the_previous_day() {
        let cal = cal(2);
        // 01:30 local on the 28th is still the 27th.
        assert_eq!(cal.date_of(ms("2026-11-27T23:30:00Z")), date(2026, 11, 27));
        // 04:00 local starts the 28th.
        assert_eq!(cal.date_of(ms("2026-11-28T02:00:00Z")), date(2026, 11, 28));
        assert_eq!(cal.start_of(date(2026, 11, 28)), ms("2026-11-28T02:00:00Z"));
    }

    #[test]
    fn the_same_instant_is_a_different_day_elsewhere() {
        let instant = ms("2026-11-28T01:00:00Z");
        assert_eq!(cal(2).date_of(instant), date(2026, 11, 27));
        assert_eq!(cal(9).date_of(instant), date(2026, 11, 28));
        assert_eq!(cal(-8).date_of(instant), date(2026, 11, 27));
    }

    #[test]
    fn spans_split_at_the_day_boundary() {
        let cal = cal(0);
        let mut days = BTreeMap::new();
        // 03:00 to 05:30 UTC crosses 04:00.
        cal.bucket(&[(ms("2026-11-28T03:00:00Z"), ms("2026-11-28T05:30:00Z"))], &mut days);
        assert_eq!(days[&date(2026, 11, 27)], 3_600_000);
        assert_eq!(days[&date(2026, 11, 28)], 5_400_000);
    }

    #[test]
    fn weeks_and_union() {
        let cal = cal(0);
        // 2026-11-28 is a Saturday.
        assert_eq!(cal.week_of(date(2026, 11, 28)), date(2026, 11, 23));
        assert_eq!(cal.week_of(date(2026, 11, 23)), date(2026, 11, 23));
        assert_eq!(union(vec![(5, 9), (0, 3), (2, 6), (20, 30)]), vec![(0, 9), (20, 30)]);
    }
}
