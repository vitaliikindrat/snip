//! Sessions, totals, streaks, the heatmap and goal progress. Everything is
//! computed from intervals at call time; nothing is pre-aggregated.

use crate::{
    cal::{self, Cal},
    model::{Entry, Goal, Interval, Period, TargetKind},
    parse, Ctx, Result, Store,
};
use jiff::civil::Date;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The live records, loaded once and shared by everything computed for one
/// screen or one command.
pub struct Data {
    pub entries: Vec<Entry>,
    pub intervals: Vec<Interval>,
    pub goals: Vec<Goal>,
}

impl Data {
    pub fn load(s: &Store) -> Result<Data> {
        Ok(Data { entries: s.entries()?, intervals: s.intervals()?, goals: s.goals()? })
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }
}

/// What a stat covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    Tag(String),
    Entry(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Range {
    D7,
    D30,
    D90,
    Y1,
    All,
}

impl Range {
    pub const ALL: [Range; 5] = [Range::D7, Range::D30, Range::D90, Range::Y1, Range::All];

    pub fn parse(s: &str) -> Option<Range> {
        Range::ALL.into_iter().find(|r| r.name() == s)
    }

    pub fn name(self) -> &'static str {
        match self {
            Range::D7 => "7d",
            Range::D30 => "30d",
            Range::D90 => "90d",
            Range::Y1 => "1y",
            Range::All => "all",
        }
    }

    fn days(self) -> Option<i64> {
        match self {
            Range::D7 => Some(7),
            Range::D30 => Some(30),
            Range::D90 => Some(90),
            // 53 weeks, the width of the heatmap.
            Range::Y1 => Some(371),
            Range::All => None,
        }
    }
}

// Sessions.

/// A run of intervals on one entry where each gap is shorter than
/// `session_gap`. Derived, never stored.
#[derive(Clone, Debug, Serialize)]
pub struct Session {
    pub entry_id: String,
    pub start: i64,
    pub end: i64,
    pub seconds: i64,
    pub intervals: usize,
    pub running: bool,
}

/// `intervals` must be sorted by start. The result is sorted by start too.
pub fn sessions(intervals: &[Interval], gap_ms: i64, now: i64) -> Vec<Session> {
    let mut out: Vec<Session> = Vec::new();
    let mut last: HashMap<&str, usize> = HashMap::new();
    for interval in intervals {
        let end = interval.end_or(now);
        let millis = end - interval.start;
        match last.get(interval.entry_id.as_str()) {
            Some(&index) if interval.start - out[index].end < gap_ms => {
                let session = &mut out[index];
                session.end = session.end.max(end);
                session.seconds += millis;
                session.intervals += 1;
                session.running |= interval.end.is_none();
            }
            _ => {
                last.insert(&interval.entry_id, out.len());
                out.push(Session {
                    entry_id: interval.entry_id.clone(),
                    start: interval.start,
                    end,
                    seconds: millis,
                    intervals: 1,
                    running: interval.end.is_none(),
                });
            }
        }
    }
    for session in &mut out {
        session.seconds /= 1000;
    }
    out
}

/// Ids of intervals that overlap another one. Only a sync merge can produce
/// them; History flags them and nothing is trimmed automatically.
pub fn conflicts(intervals: &[Interval], now: i64) -> HashSet<String> {
    let mut flagged = HashSet::new();
    let mut reach: Option<(&Interval, i64)> = None;
    for interval in intervals {
        if let Some((other, end)) = reach {
            if interval.start < end {
                flagged.insert(interval.id.clone());
                flagged.insert(other.id.clone());
            }
        }
        let end = interval.end_or(now);
        if reach.map_or(true, |(_, r)| end > r) {
            reach = Some((interval, end));
        }
    }
    flagged
}

// Day buckets.

fn spans<'a>(intervals: impl Iterator<Item = &'a Interval>, now: i64) -> Vec<(i64, i64)> {
    cal::union(intervals.map(|i| (i.start, i.end_or(now))).collect())
}

/// Milliseconds per logical day. Overlapping intervals count once.
pub fn day_map<'a>(cal: &Cal, intervals: impl Iterator<Item = &'a Interval>, now: i64) -> BTreeMap<Date, i64> {
    let mut days = BTreeMap::new();
    cal.bucket(&spans(intervals, now), &mut days);
    days
}

fn sum(days: &BTreeMap<Date, i64>, from: Date, to: Date) -> i64 {
    days.range(from..=to).map(|(_, ms)| ms).sum()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Streak {
    pub current: u32,
    pub longest: u32,
}

/// Consecutive active days. The current streak counts through today if today
/// is already active and otherwise through yesterday: an unfinished today
/// does not break a streak.
pub fn streak(days: &BTreeMap<Date, i64>, today: Date, min_ms: i64) -> Streak {
    let active = |d: Date| days.get(&d).is_some_and(|&ms| ms >= min_ms.max(1));
    let mut longest = 0;
    let mut run = 0;
    let mut previous: Option<Date> = None;
    for (&day, _) in days.iter().filter(|(d, _)| active(**d)) {
        run = if previous.is_some_and(|p| cal::next(p) == day) { run + 1 } else { 1 };
        longest = longest.max(run);
        previous = Some(day);
    }
    let mut day = if active(today) { today } else { cal::prev(today) };
    let mut current = 0;
    while active(day) {
        current += 1;
        day = cal::prev(day);
    }
    Streak { current, longest }
}

// Goals.

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GoalProgress {
    pub period: Period,
    pub target_seconds: i64,
    pub done_seconds: i64,
    pub met: bool,
    /// Consecutive periods met. Left out where history is not loaded (`status`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streak: Option<u32>,
}

fn period_of(cal: &Cal, period: Period, day: Date) -> (Date, Date) {
    match period {
        Period::Day => (day, day),
        Period::Week => {
            let first = cal.week_of(day);
            (first, cal::add_days(first, 6))
        }
    }
}

/// Progress on the goal in force for a target, from that target's day map.
/// Past periods are judged by the goal that was in force when they ended.
pub fn goal_progress(
    cal: &Cal,
    now: i64,
    goals: &[Goal],
    kind: TargetKind,
    target: &str,
    days: &BTreeMap<Date, i64>,
    with_streak: bool,
) -> Option<GoalProgress> {
    let versions: Vec<&Goal> = goals.iter().filter(|g| g.target_kind == kind && g.target == target).collect();
    let current = versions.iter().rev().find(|g| g.effective_to.is_none())?;
    let today = cal.date_of(now);
    let (first, last) = period_of(cal, current.period, today);
    let done = sum(days, first, last);
    let met = done >= current.minutes * 60_000;

    let streak = with_streak.then(|| {
        let mut count = u32::from(met);
        let mut day = cal::prev(first);
        // Ten years of periods is more than any streak needs.
        for _ in 0..3660 {
            let (first, last) = period_of(cal, current.period, day);
            let end = cal.end_of(last);
            let in_force = versions.iter().rev().find(|g| {
                g.period == current.period && g.effective_from < end && g.effective_to.map_or(true, |to| to >= end)
            });
            match in_force {
                Some(goal) if sum(days, first, last) >= goal.minutes * 60_000 => count += 1,
                _ => break,
            }
            day = cal::prev(first);
        }
        count
    });

    Some(GoalProgress {
        period: current.period,
        target_seconds: current.minutes * 60,
        done_seconds: done / 1000,
        met,
        streak,
    })
}

// Per-entry summaries, for the Home list and `entry list`.

#[derive(Clone, Debug, Serialize)]
pub struct EntrySummary {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub tags: Vec<String>,
    pub archived: bool,
    pub notes_dir: Option<String>,
    pub today_seconds: i64,
    pub week_seconds: i64,
    pub total_seconds: i64,
    pub streak: Streak,
    pub goal: Option<GoalProgress>,
    pub last_active_at: Option<String>,
    #[serde(skip)]
    pub last_active: Option<i64>,
}

pub fn summaries(data: &Data, ctx: &Ctx) -> Vec<EntrySummary> {
    let cal = ctx.cal();
    let today = cal.date_of(ctx.now);
    let week = cal.week_of(today);
    let mut by_entry: HashMap<&str, Vec<&Interval>> = HashMap::new();
    for interval in &data.intervals {
        by_entry.entry(&interval.entry_id).or_default().push(interval);
    }
    data.entries
        .iter()
        .map(|entry| {
            let own = by_entry.get(entry.id.as_str()).cloned().unwrap_or_default();
            let days = day_map(&cal, own.iter().copied(), ctx.now);
            let last_active = own.iter().map(|i| i.end_or(ctx.now)).max();
            // The entry's own goal, else a goal on one of its tags.
            let goal = goal_progress(&cal, ctx.now, &data.goals, TargetKind::Entry, &entry.id, &days, true)
                .or_else(|| entry.tags.iter().find_map(|tag| tag_goal(data, ctx, &cal, tag)));
            EntrySummary {
                id: entry.id.clone(),
                slug: entry.slug.clone(),
                name: entry.name.clone(),
                tags: entry.tags.clone(),
                archived: entry.archived,
                notes_dir: entry.notes_dir.clone(),
                today_seconds: sum(&days, today, today) / 1000,
                week_seconds: sum(&days, week, today) / 1000,
                total_seconds: days.values().sum::<i64>() / 1000,
                streak: streak(&days, today, ctx.cfg.streak_min_ms()),
                goal,
                last_active_at: last_active.map(|ms| parse::rfc3339(ms, &ctx.tz)),
                last_active,
            }
        })
        .collect()
}

fn tag_goal(data: &Data, ctx: &Ctx, cal: &Cal, tag: &str) -> Option<GoalProgress> {
    crate::ops::current_goal(&data.goals, TargetKind::Tag, tag)?;
    let days = day_map(cal, scoped(data, &Scope::Tag(tag.to_string())), ctx.now);
    goal_progress(cal, ctx.now, &data.goals, TargetKind::Tag, tag, &days, true)
}

/// The live intervals a scope covers.
pub fn scoped<'a>(data: &'a Data, scope: &'a Scope) -> impl Iterator<Item = &'a Interval> + 'a {
    let tagged: HashSet<&str> = match scope {
        Scope::Tag(tag) => data.entries.iter().filter(|e| e.tags.contains(tag)).map(|e| e.id.as_str()).collect(),
        _ => HashSet::new(),
    };
    data.intervals.iter().filter(move |i| match scope {
        Scope::All => true,
        Scope::Tag(_) => tagged.contains(i.entry_id.as_str()),
        Scope::Entry(id) => &i.entry_id == id,
    })
}

// The stats pane and `snip stats`.

#[derive(Clone, Debug, Serialize)]
pub struct Day {
    pub date: String,
    pub seconds: i64,
    /// Heatmap intensity, 0 to 4.
    pub level: u8,
    #[serde(skip)]
    pub day: Date,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Totals {
    pub today_seconds: i64,
    pub week_seconds: i64,
    pub last_30_days_seconds: i64,
    pub range_seconds: i64,
    pub all_time_seconds: i64,
    pub active_days: i64,
    pub average_per_active_day_seconds: i64,
    pub sessions: usize,
    pub longest_session_seconds: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Share {
    pub slug: String,
    pub name: String,
    pub seconds: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TagShare {
    pub tag: String,
    pub seconds: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct WeekdayShare {
    pub weekday: &'static str,
    pub seconds: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Stats {
    pub scope: String,
    pub range: &'static str,
    pub from: String,
    pub to: String,
    pub totals: Totals,
    pub streak: Streak,
    pub goal: Option<GoalProgress>,
    pub by_entry: Vec<Share>,
    pub by_tag: Vec<TagShare>,
    pub by_weekday: Vec<WeekdayShare>,
    pub days: Vec<Day>,
}

/// Level 0 is no time; 1 to 4 are quartiles of the non-zero days in view.
/// With a daily goal, level 4 means goal met and the days short of it share
/// 1 to 3 as thirds.
fn levels(values: &[i64], daily_goal_ms: Option<i64>) -> Vec<u8> {
    let mut nonzero: Vec<i64> =
        values.iter().copied().filter(|&v| v > 0 && daily_goal_ms.map_or(true, |goal| v < goal)).collect();
    nonzero.sort_unstable();
    let parts: usize = if daily_goal_ms.is_some() { 3 } else { 4 };
    // The largest value of each part but the last.
    let cuts: Vec<i64> = (1..parts)
        .map(|part| nonzero.get((nonzero.len() * part).div_ceil(parts).saturating_sub(1)).copied().unwrap_or(0))
        .collect();
    values
        .iter()
        .map(|&v| match daily_goal_ms {
            _ if v <= 0 => 0,
            Some(goal) if v >= goal => 4,
            _ => 1 + cuts.iter().filter(|&&cut| v > cut).count() as u8,
        })
        .collect()
}

const WEEKDAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

pub fn compute(data: &Data, ctx: &Ctx, scope: &Scope, range: Range) -> Stats {
    let cal = ctx.cal();
    let now = ctx.now;
    let today = cal.date_of(now);
    let days = day_map(&cal, scoped(data, scope), now);
    let first_day = days.keys().next().copied().unwrap_or(today);
    let from = match range.days() {
        Some(n) => cal::add_days(today, 1 - n),
        None => first_day.min(today),
    };
    let from_ms = cal.start_of(from);

    let goal = match scope {
        Scope::All => None,
        Scope::Tag(tag) => goal_progress(&cal, now, &data.goals, TargetKind::Tag, tag, &days, true),
        Scope::Entry(id) => goal_progress(&cal, now, &data.goals, TargetKind::Entry, id, &days, true),
    };
    let daily_goal = goal.as_ref().filter(|g| g.period == Period::Day).map(|g| g.target_seconds * 1000);

    let mut dates = Vec::new();
    let mut day = from;
    while day <= today {
        dates.push(day);
        day = cal::next(day);
    }
    let values: Vec<i64> = dates.iter().map(|d| days.get(d).copied().unwrap_or(0)).collect();
    let level = levels(&values, daily_goal);
    let day_rows: Vec<Day> = dates
        .iter()
        .zip(&values)
        .zip(&level)
        .map(|((&day, &ms), &level)| Day { date: day.to_string(), seconds: ms / 1000, level, day })
        .collect();

    let in_range: Vec<Interval> = scoped(data, scope).filter(|i| i.end_or(now) > from_ms).cloned().collect();
    let range_sessions: Vec<Session> =
        sessions(&in_range, ctx.cfg.session_gap_ms(), now).into_iter().filter(|s| s.end > from_ms).collect();
    let streak_min = ctx.cfg.streak_min_ms().max(1);
    let active_days = values.iter().filter(|&&v| v >= streak_min).count() as i64;
    let range_ms: i64 = values.iter().sum();
    let active_ms: i64 = values.iter().filter(|&&v| v >= streak_min).sum();

    // Each entry's own time in the range: an overlap counts fully for both.
    let mut per_entry: HashMap<&str, i64> = HashMap::new();
    for interval in &in_range {
        let clipped = (interval.end_or(now) - interval.start.max(from_ms)).max(0);
        *per_entry.entry(&interval.entry_id).or_default() += clipped;
    }
    let mut by_entry: Vec<Share> = Vec::new();
    let mut per_tag: BTreeMap<&str, i64> = BTreeMap::new();
    for (id, ms) in &per_entry {
        if let Some(entry) = data.entry(id) {
            by_entry.push(Share { slug: entry.slug.clone(), name: entry.name.clone(), seconds: ms / 1000 });
            for tag in &entry.tags {
                *per_tag.entry(tag).or_default() += ms;
            }
        }
    }
    by_entry.sort_by(|a, b| b.seconds.cmp(&a.seconds).then_with(|| a.slug.cmp(&b.slug)));
    let mut by_tag: Vec<TagShare> =
        per_tag.into_iter().map(|(tag, ms)| TagShare { tag: tag.to_string(), seconds: ms / 1000 }).collect();
    by_tag.sort_by(|a, b| b.seconds.cmp(&a.seconds).then_with(|| a.tag.cmp(&b.tag)));

    let mut weekday = [0i64; 7];
    for (day, ms) in dates.iter().zip(&values) {
        weekday[day.weekday().to_monday_zero_offset() as usize] += ms;
    }

    Stats {
        scope: match scope {
            Scope::All => "all".to_string(),
            Scope::Tag(tag) => format!("#{tag}"),
            Scope::Entry(id) => data.entry(id).map(|e| e.slug.clone()).unwrap_or_else(|| id.clone()),
        },
        range: range.name(),
        from: from.to_string(),
        to: today.to_string(),
        totals: Totals {
            today_seconds: sum(&days, today, today) / 1000,
            week_seconds: sum(&days, cal.week_of(today), today) / 1000,
            last_30_days_seconds: sum(&days, cal::add_days(today, -29), today) / 1000,
            range_seconds: range_ms / 1000,
            all_time_seconds: days.values().sum::<i64>() / 1000,
            active_days,
            average_per_active_day_seconds: if active_days > 0 { active_ms / active_days / 1000 } else { 0 },
            sessions: range_sessions.len(),
            longest_session_seconds: range_sessions.iter().map(|s| s.seconds).max().unwrap_or(0),
        },
        streak: streak(&days, today, streak_min),
        goal,
        by_entry,
        by_tag,
        by_weekday: WEEKDAYS
            .iter()
            .zip(weekday)
            .map(|(&name, ms)| WeekdayShare { weekday: name, seconds: ms / 1000 })
            .collect(),
        days: day_rows,
    }
}
