//! The timer. Three states, and every transition is a single transaction:
//!
//! - idle: no open interval, no current entry
//! - running: one interval with no end
//! - paused: no open interval, current entry set

use crate::{
    config::StaleAction,
    model::{new_id, Entry, Interval, Mode, Origin, Phase, State},
    ops, Ctx, Error, Result, Store,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TimerState {
    Idle,
    Running,
    Paused,
}

pub fn state_of(state: &State, open: Option<&Interval>) -> TimerState {
    match (open, &state.current_entry_id) {
        (Some(_), _) => TimerState::Running,
        (None, Some(_)) => TimerState::Paused,
        (None, None) => TimerState::Idle,
    }
}

pub fn is_stale(open: &Interval, ctx: &Ctx) -> bool {
    open.end.is_none() && ctx.now - open.start > ctx.cfg.stale_after_ms()
}

/// With `stale_action = "cap"`, closes a forgotten timer at `start +
/// stale_after` and marks it `capped`. Every mutating command calls this
/// first, on its own, so the cap stays even when the command itself is
/// refused. In `warn` mode it does nothing: no recorded time ever changes
/// silently.
pub fn cap_stale(s: &Store, ctx: &Ctx) -> Result<Option<Interval>> {
    if ctx.cfg.stale_action != StaleAction::Cap {
        return Ok(None);
    }
    s.tx(|| {
        let Some(mut open) = s.open_interval()?.filter(|o| is_stale(o, ctx)) else {
            return Ok(None);
        };
        open.end = Some(open.start + ctx.cfg.stale_after_ms());
        open.origin = Origin::Capped;
        s.put_interval(&mut open, ctx.now)?;
        Ok(Some(open))
    })
}

fn close(s: &Store, ctx: &Ctx, open: &mut Interval, at: Option<i64>) -> Result<()> {
    let end = match at {
        Some(at) if at > ctx.now => return Err(Error::user("in_future", "that time is in the future")),
        Some(at) if at <= open.start => {
            return Err(Error::user("invalid_interval", "that time is before the running interval started"))
        }
        Some(at) => at,
        // The clock may have moved backwards; never record a negative interval.
        None => ctx.now.max(open.start),
    };
    open.end = Some(end);
    s.put_interval(open, ctx.now)
}

fn open_on(s: &Store, ctx: &Ctx, entry_id: &str, at: i64) -> Result<()> {
    let mut interval = Interval {
        id: new_id(),
        entry_id: entry_id.to_string(),
        start: at,
        end: None,
        origin: Origin::Timer,
        updated_at: crate::hlc::Stamp::zero(),
        deleted: false,
    };
    s.put_interval(&mut interval, ctx.now)
}

/// Time started again by hand during a pomodoro break: that is a work phase.
fn back_to_work(state: &mut State, now: i64) {
    if state.mode == Mode::Pomodoro && state.phase == Phase::Break {
        state.phase = Phase::Work;
        state.phase_started_at = Some(now);
    }
}

/// Closes any open interval at `at` (default now), opens a new one on
/// `entry`, and makes it current. Returns false when `entry` was already
/// running, which is not an error.
pub fn start(s: &Store, ctx: &Ctx, entry: &Entry, at: Option<i64>) -> Result<bool> {
    cap_stale(s, ctx)?;
    s.tx(|| {
        if entry.deleted || entry.archived {
            return Err(Error::user("entry_archived", format!("{:?} is archived; unarchive it first", entry.name)));
        }
        let begin = at.unwrap_or(ctx.now);
        if begin > ctx.now {
            return Err(Error::user("in_future", "that time is in the future"));
        }
        match s.open_interval()? {
            Some(open) if open.entry_id == entry.id => return Ok(false),
            Some(mut open) => close(s, ctx, &mut open, at)?,
            None => ops::validate(s, ctx, begin, None, None)?,
        }
        open_on(s, ctx, &entry.id, begin)?;
        let mut state = s.state()?;
        state.current_entry_id = Some(entry.id.clone());
        back_to_work(&mut state, ctx.now);
        s.put_state(&mut state, ctx.now)?;
        Ok(true)
    })
}

/// Closes the open interval. The current entry stays set.
pub fn pause(s: &Store, ctx: &Ctx) -> Result<()> {
    cap_stale(s, ctx)?;
    s.tx(|| {
        match s.open_interval()? {
            Some(mut open) => close(s, ctx, &mut open, None),
            None if s.state()?.current_entry_id.is_some() => Err(Error::nothing("already paused")),
            None => Err(Error::nothing("nothing is running")),
        }
    })
}

/// Opens a new interval on the current entry.
pub fn resume(s: &Store, ctx: &Ctx) -> Result<()> {
    cap_stale(s, ctx)?;
    s.tx(|| {
        if s.open_interval()?.is_some() {
            return Err(Error::nothing("already running"));
        }
        let mut state = s.state()?;
        let Some(entry_id) = state.current_entry_id.clone() else {
            return Err(Error::user("idle", "nothing to resume; start an entry first"));
        };
        ops::live_entry(s, &entry_id)?;
        ops::validate(s, ctx, ctx.now, None, None)?;
        open_on(s, ctx, &entry_id, ctx.now)?;
        if state.mode == Mode::Pomodoro && state.phase == Phase::Break {
            back_to_work(&mut state, ctx.now);
            s.put_state(&mut state, ctx.now)?;
        }
        Ok(())
    })
}

/// Running becomes paused, paused becomes running, idle is an error.
pub fn toggle(s: &Store, ctx: &Ctx) -> Result<TimerState> {
    cap_stale(s, ctx)?;
    s.tx(|| {
        if s.open_interval()?.is_some() {
            pause(s, ctx)?;
            Ok(TimerState::Paused)
        } else {
            resume(s, ctx)?;
            Ok(TimerState::Running)
        }
    })
}

/// Closes the open interval (at `at`, for a forgotten timer) and clears the
/// current entry.
pub fn stop(s: &Store, ctx: &Ctx, at: Option<i64>) -> Result<()> {
    // An explicit time is the user fixing a forgotten timer themselves.
    if at.is_none() {
        cap_stale(s, ctx)?;
    }
    s.tx(|| {
        let open = s.open_interval()?;
        let mut state = s.state()?;
        if open.is_none() && state.current_entry_id.is_none() {
            return Err(Error::nothing("nothing is running"));
        }
        match open {
            Some(mut open) => close(s, ctx, &mut open, at)?,
            None if at.is_some() => return Err(Error::nothing("nothing is running; the timer is paused")),
            None => {}
        }
        state.current_entry_id = None;
        s.put_state(&mut state, ctx.now)
    })
}

/// `--after D`: a stop time measured from the running interval's start.
pub fn after_start(s: &Store, after_ms: i64) -> Result<i64> {
    match s.open_interval()? {
        Some(open) => Ok(open.start + after_ms),
        None => Err(Error::nothing("nothing is running")),
    }
}
