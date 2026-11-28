//! `snip status`: the current state in one cheap read. It looks at the last
//! week of intervals only, never at the whole history, and never syncs.

use crate::{
    cal,
    model::{Entry, Interval, Period, TargetKind},
    ops, parse, pomodoro,
    pomodoro::PomodoroView,
    stats::GoalProgress,
    timer::{self, TimerState},
    Ctx, Result, Store,
};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct EntryRef {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub tags: Vec<String>,
}

impl From<&Entry> for EntryRef {
    fn from(e: &Entry) -> Self {
        EntryRef { id: e.id.clone(), slug: e.slug.clone(), name: e.name.clone(), tags: e.tags.clone() }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Status {
    pub v: u32,
    pub state: TimerState,
    pub entry: Option<EntryRef>,
    pub interval_started_at: Option<String>,
    pub interval_seconds: i64,
    pub session_seconds: i64,
    pub entry_today_seconds: i64,
    pub today_seconds: i64,
    pub stale: bool,
    pub goal: Option<GoalProgress>,
    pub pomodoro: Option<PomodoroView>,
    pub last_sync_at: Option<String>,
    pub last_sync_error: Option<String>,
}

fn clipped<'a>(intervals: impl Iterator<Item = &'a Interval>, from: i64, now: i64) -> i64 {
    let spans = intervals.map(|i| (i.start.max(from), i.end_or(now))).filter(|(s, e)| e > s).collect();
    cal::union(spans).iter().map(|(s, e)| e - s).sum()
}

/// The entry's current session: its newest intervals, back to the first gap
/// of `session_gap` or more.
fn session_ms(s: &Store, ctx: &Ctx, entry_id: &str) -> Result<i64> {
    let gap = ctx.cfg.session_gap_ms();
    let mut total = 0;
    let mut next_start: Option<i64> = None;
    for interval in s.recent_intervals_of(entry_id, 200)? {
        let end = interval.end_or(ctx.now);
        if next_start.is_some_and(|start| start - end >= gap) {
            break;
        }
        total += end - interval.start;
        next_start = Some(interval.start);
    }
    Ok(total)
}

pub fn status(s: &Store, ctx: &Ctx) -> Result<Status> {
    let now = ctx.now;
    let cal = ctx.cal();
    let state = s.state()?;
    let open = s.open_interval()?;
    let timer_state = timer::state_of(&state, open.as_ref());
    let entry_id = open.as_ref().map(|o| o.entry_id.clone()).or(state.current_entry_id.clone());
    let entry = match &entry_id {
        Some(id) => s.entry(id)?.filter(|e| !e.deleted),
        None => None,
    };

    let today = cal.date_of(now);
    let day_start = cal.start_of(today);
    let week_start = cal.start_of(cal.week_of(today));
    let recent = s.intervals_since(week_start.min(day_start))?;

    let goal = match &entry {
        Some(entry) => {
            let goals = s.goals()?;
            let own = ops::current_goal(&goals, TargetKind::Entry, &entry.id);
            let tagged = || entry.tags.iter().find_map(|t| ops::current_goal(&goals, TargetKind::Tag, t));
            match own.or_else(tagged) {
                Some(goal) => {
                    let members: Vec<String> = match goal.target_kind {
                        TargetKind::Entry => vec![entry.id.clone()],
                        TargetKind::Tag => s
                            .entries()?
                            .into_iter()
                            .filter(|e| e.tags.contains(&goal.target))
                            .map(|e| e.id)
                            .collect(),
                    };
                    let from = if goal.period == Period::Week { week_start } else { day_start };
                    let done = clipped(recent.iter().filter(|i| members.contains(&i.entry_id)), from, now);
                    Some(GoalProgress {
                        period: goal.period,
                        target_seconds: goal.minutes * 60,
                        done_seconds: done / 1000,
                        met: done >= goal.minutes * 60_000,
                        streak: None,
                    })
                }
                None => None,
            }
        }
        None => None,
    };

    Ok(Status {
        v: 1,
        state: timer_state,
        interval_started_at: open.as_ref().map(|o| parse::rfc3339(o.start, &ctx.tz)),
        interval_seconds: open.as_ref().map_or(0, |o| o.millis(now) / 1000),
        session_seconds: match &entry {
            Some(entry) => session_ms(s, ctx, &entry.id)? / 1000,
            None => 0,
        },
        entry_today_seconds: match &entry {
            Some(entry) => clipped(recent.iter().filter(|i| i.entry_id == entry.id), day_start, now) / 1000,
            None => 0,
        },
        today_seconds: clipped(recent.iter(), day_start, now) / 1000,
        stale: open.as_ref().is_some_and(|o| timer::is_stale(o, ctx)),
        goal,
        pomodoro: pomodoro::view(s, ctx, &state)?,
        last_sync_at: s
            .meta("last_sync_at")?
            .and_then(|ms| ms.parse::<i64>().ok())
            .map(|ms| parse::rfc3339(ms, &ctx.tz)),
        last_sync_error: s.meta("last_sync_error")?,
        entry: entry.as_ref().map(EntryRef::from),
    })
}
