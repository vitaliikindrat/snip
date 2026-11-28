//! Pomodoro is a display layer over the count-up timer: four synced fields
//! and no new kind of time record. The phase clock is computed from
//! timestamps, so it stays correct while nothing is running.

use crate::{
    model::{Mode, Phase, State},
    timer, Ctx, Error, Result, Store,
};
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PomodoroView {
    pub phase: Phase,
    /// Negative once the phase is overdue.
    pub remaining_seconds: i64,
    pub due: bool,
    pub completed: u32,
    /// How long this phase is meant to last, for drawing progress.
    pub length_seconds: i64,
}

fn long_break(ctx: &Ctx, state: &State) -> bool {
    state.completed > 0 && state.completed.is_multiple_of(ctx.cfg.pomodoro.long_break_every)
}

/// A work phase lasts for tracked time, so pausing pauses it. A break lasts
/// for wall-clock time.
pub fn view(s: &Store, ctx: &Ctx, state: &State) -> Result<Option<PomodoroView>> {
    if state.mode != Mode::Pomodoro {
        return Ok(None);
    }
    let started = state.phase_started_at.unwrap_or(ctx.now);
    let (length, elapsed) = match state.phase {
        Phase::Work => {
            let tracked: i64 = s
                .intervals_since(started)?
                .iter()
                .map(|i| (i.end_or(ctx.now) - i.start.max(started)).max(0))
                .sum();
            (ctx.cfg.work_ms(), tracked)
        }
        Phase::Break => (ctx.cfg.break_ms(long_break(ctx, state)), (ctx.now - started).max(0)),
    };
    let remaining = (length - elapsed).div_euclid(1000);
    Ok(Some(PomodoroView {
        phase: state.phase,
        remaining_seconds: remaining,
        due: remaining <= 0,
        completed: state.completed,
        length_seconds: length / 1000,
    }))
}

pub fn enable(s: &Store, ctx: &Ctx) -> Result<()> {
    s.tx(|| {
        let mut state = s.state()?;
        if state.mode == Mode::Pomodoro {
            return Err(Error::nothing("pomodoro is already on"));
        }
        state.mode = Mode::Pomodoro;
        state.phase = Phase::Work;
        state.phase_started_at = Some(ctx.now);
        state.completed = 0;
        s.put_state(&mut state, ctx.now)
    })
}

pub fn disable(s: &Store, ctx: &Ctx) -> Result<()> {
    s.tx(|| {
        let mut state = s.state()?;
        if state.mode == Mode::Countup {
            return Err(Error::nothing("pomodoro is already off"));
        }
        state.mode = Mode::Countup;
        state.phase = Phase::Work;
        state.phase_started_at = None;
        s.put_state(&mut state, ctx.now)
    })
}

fn pomodoro_state(s: &Store) -> Result<State> {
    let state = s.state()?;
    if state.mode != Mode::Pomodoro {
        return Err(Error::user("pomodoro_off", "pomodoro is off; turn it on with `snip pomodoro on`"));
    }
    Ok(state)
}

/// Confirms what snip suggested. In a work phase: take the break, which
/// pauses the timer (break time is not recorded). In a break: back to work,
/// which resumes it. Returns the phase now in force.
pub fn confirm(s: &Store, ctx: &Ctx) -> Result<Phase> {
    s.tx(|| {
        let mut state = pomodoro_state(s)?;
        match state.phase {
            Phase::Work => {
                // A break taken early is still a break, but not a finished pomodoro.
                if view(s, ctx, &state)?.is_some_and(|v| v.due) {
                    state.completed += 1;
                }
                state.phase = Phase::Break;
                state.phase_started_at = Some(ctx.now);
                s.put_state(&mut state, ctx.now)?;
                if s.open_interval()?.is_some() {
                    timer::pause(s, ctx)?;
                }
                Ok(Phase::Break)
            }
            Phase::Break => {
                work(s, ctx, &mut state)?;
                Ok(Phase::Work)
            }
        }
    })
}

/// Declines the break: the next work phase starts now and the timer keeps
/// running. During a break it ends the break, like [`confirm`].
pub fn skip(s: &Store, ctx: &Ctx) -> Result<Phase> {
    s.tx(|| {
        let mut state = pomodoro_state(s)?;
        if state.phase == Phase::Work {
            if !view(s, ctx, &state)?.is_some_and(|v| v.due) {
                return Err(Error::nothing("no break is due yet"));
            }
            state.completed += 1;
        }
        work(s, ctx, &mut state)?;
        Ok(Phase::Work)
    })
}

fn work(s: &Store, ctx: &Ctx, state: &mut State) -> Result<()> {
    state.phase = Phase::Work;
    state.phase_started_at = Some(ctx.now);
    s.put_state(state, ctx.now)?;
    if s.open_interval()?.is_none() && state.current_entry_id.is_some() {
        timer::resume(s, ctx)?;
    }
    Ok(())
}
