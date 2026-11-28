//! The timer, stats and import rules, each against a fake clock.

use jiff::tz::TimeZone;
use snip_core::{
    config::StaleAction,
    error::Kind,
    export,
    model::{Mode, Origin, Period, Phase, Record, TargetKind},
    ops, parse, pomodoro,
    stats::{self, Data, Range, Scope},
    status::status,
    timer::{self, TimerState},
    Config, Ctx, Store,
};

const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;

fn tz() -> TimeZone {
    TimeZone::fixed(jiff::tz::offset(2))
}

/// A context at a local time such as `2026-11-28T10:00`.
fn at(local: &str) -> Ctx {
    let now = parse::time(local, 0, &tz()).unwrap();
    Ctx::new(now, tz(), Config::default())
}

fn later(ctx: &Ctx, ms: i64) -> Ctx {
    Ctx::new(ctx.now + ms, ctx.tz.clone(), ctx.cfg.clone())
}

fn setup() -> (Store, Ctx) {
    (Store::memory().unwrap(), at("2026-11-28T10:00"))
}

#[test]
fn timer_walks_through_its_states() {
    let (s, ctx) = setup();
    let book = ops::add_entry(&s, &ctx, "kubernetes in action book", &["learning".into()], None).unwrap();
    let guitar = ops::add_entry(&s, &ctx, "guitar", &[], None).unwrap();
    assert_eq!(status(&s, &ctx).unwrap().state, TimerState::Idle);
    assert_eq!(timer::toggle(&s, &ctx).unwrap_err().kind, Kind::User);
    assert_eq!(timer::pause(&s, &ctx).unwrap_err().kind, Kind::Nothing);

    assert!(timer::start(&s, &ctx, &book, None).unwrap());
    // Starting what is already running does nothing.
    let ctx = later(&ctx, 10 * MIN);
    assert!(!timer::start(&s, &ctx, &book, None).unwrap());
    assert_eq!(s.intervals().unwrap().len(), 1);

    // Switching closes the open interval at the same instant.
    assert!(timer::start(&s, &ctx, &guitar, None).unwrap());
    let intervals = s.intervals().unwrap();
    assert_eq!(intervals[0].end, Some(ctx.now));
    assert_eq!(intervals[1].start, ctx.now);
    assert_eq!(intervals[1].end, None);

    let ctx = later(&ctx, 5 * MIN);
    timer::pause(&s, &ctx).unwrap();
    let st = status(&s, &ctx).unwrap();
    assert_eq!(st.state, TimerState::Paused);
    assert_eq!(st.entry.unwrap().slug, "guitar");
    assert_eq!(st.session_seconds, 300);

    let ctx = later(&ctx, 5 * MIN);
    assert_eq!(timer::toggle(&s, &ctx).unwrap(), TimerState::Running);
    assert_eq!(timer::resume(&s, &ctx).unwrap_err().kind, Kind::Nothing);

    let ctx = later(&ctx, 5 * MIN);
    timer::stop(&s, &ctx, None).unwrap();
    let st = status(&s, &ctx).unwrap();
    assert_eq!(st.state, TimerState::Idle);
    assert!(st.entry.is_none());
    assert_eq!(st.today_seconds, 20 * 60);
    assert_eq!(timer::stop(&s, &ctx, None).unwrap_err().kind, Kind::Nothing);
}

#[test]
fn the_database_refuses_a_second_running_interval() {
    let (s, ctx) = setup();
    let a = ops::add_entry(&s, &ctx, "a", &[], None).unwrap();
    timer::start(&s, &ctx, &a, None).unwrap();
    let mut second = s.open_interval().unwrap().unwrap();
    second.id = snip_core::model::new_id();
    assert!(s.write(&Record::Interval(second), true).is_err());
}

#[test]
fn a_forgotten_timer_warns_or_is_capped() {
    let (s, ctx) = setup();
    let a = ops::add_entry(&s, &ctx, "a", &[], None).unwrap();
    timer::start(&s, &ctx, &a, None).unwrap();

    // warn: nothing changes on its own.
    let next = later(&ctx, 9 * HOUR);
    assert!(status(&s, &next).unwrap().stale);
    assert!(timer::cap_stale(&s, &next).unwrap().is_none());
    assert_eq!(status(&s, &next).unwrap().interval_seconds, 9 * 3600);

    // `stop --at` and `stop --after` backdate.
    let end = timer::after_start(&s, 90 * MIN).unwrap();
    timer::stop(&s, &next, Some(end)).unwrap();
    assert_eq!(s.intervals().unwrap()[0].end, Some(ctx.now + 90 * MIN));

    // cap: the next mutating command closes it at start + stale_after.
    let mut capping = later(&next, HOUR);
    capping.cfg.stale_action = StaleAction::Cap;
    timer::start(&s, &capping, &a, None).unwrap();
    let much_later = later(&capping, 20 * HOUR);
    timer::pause(&s, &much_later).unwrap_err();
    let capped = s.intervals().unwrap().pop().unwrap();
    assert_eq!(capped.end, Some(capping.now + 4 * HOUR));
    assert_eq!(capped.origin, Origin::Capped);
    assert_eq!(status(&s, &much_later).unwrap().state, TimerState::Paused);
}

#[test]
fn a_clock_that_moved_backwards_shows_zero() {
    let (s, ctx) = setup();
    let a = ops::add_entry(&s, &ctx, "a", &[], None).unwrap();
    timer::start(&s, &ctx, &a, None).unwrap();
    let before = later(&ctx, -HOUR);
    let st = status(&s, &before).unwrap();
    assert_eq!(st.interval_seconds, 0);
    assert_eq!(st.today_seconds, 0);
    timer::pause(&s, &before).unwrap();
    let interval = &s.intervals().unwrap()[0];
    assert_eq!(interval.end, Some(interval.start));
}

#[test]
fn manual_edits_are_validated() {
    let (s, ctx) = setup();
    let a = ops::add_entry(&s, &ctx, "a", &[], None).unwrap();
    let b = ops::add_entry(&s, &ctx, "b", &[], None).unwrap();
    let base = ctx.now - 5 * HOUR;
    let first = ops::add_interval(&s, &ctx, &a.id, base, base + HOUR).unwrap();
    assert_eq!(first.origin, Origin::Manual);

    let overlap = ops::add_interval(&s, &ctx, &b.id, base + 30 * MIN, base + 2 * HOUR).unwrap_err();
    assert_eq!(overlap.code, "overlap");
    assert!(overlap.message.contains("a 2026-11-28 05:00 to 06:00"), "{}", overlap.message);
    assert_eq!(ops::add_interval(&s, &ctx, &a.id, ctx.now, ctx.now + HOUR).unwrap_err().code, "in_future");
    assert_eq!(ops::add_interval(&s, &ctx, &a.id, base + 2 * HOUR, base + 2 * HOUR).unwrap_err().code, "invalid_interval");

    // Touching intervals do not overlap; an interval does not overlap itself.
    ops::add_interval(&s, &ctx, &b.id, base + HOUR, base + 2 * HOUR).unwrap();
    let moved = ops::edit_interval(&s, &ctx, &first.id, Some(base - HOUR), None, Some(&b.id)).unwrap();
    assert_eq!((moved.start, moved.entry_id.as_str()), (base - HOUR, b.id.as_str()));
    assert_eq!(ops::edit_interval(&s, &ctx, &first.id, None, Some(base + 90 * MIN), None).unwrap_err().code, "overlap");

    // The short id shown in lists finds the interval again.
    assert_eq!(ops::resolve_interval(&s, ops::short_id(&first.id)).unwrap().id, first.id);
    ops::delete_interval(&s, &ctx, &first.id).unwrap();
    assert_eq!(s.intervals().unwrap().len(), 1);
}

#[test]
fn entries_resolve_by_slug_prefix_and_fuzzy_match() {
    let (s, ctx) = setup();
    ops::add_entry(&s, &ctx, "kubernetes in action book", &[], None).unwrap();
    ops::add_entry(&s, &ctx, "kubernetes the hard way", &[], None).unwrap();
    ops::add_entry(&s, &ctx, "Guitar", &["Music".into()], None).unwrap();
    assert_eq!(ops::add_entry(&s, &ctx, "guitar", &[], None).unwrap_err().code, "entry_exists");

    assert_eq!(ops::resolve(&s, "guitar", false).unwrap().tags, vec!["music"]);
    assert_eq!(ops::resolve(&s, "gui", false).unwrap().slug, "guitar");
    assert_eq!(ops::resolve(&s, "hard way", false).unwrap().slug, "kubernetes-the-hard-way");
    assert_eq!(ops::resolve(&s, "kiab", false).unwrap().slug, "kubernetes-in-action-book");
    let ambiguous = ops::resolve(&s, "kube", false).unwrap_err();
    assert_eq!(ambiguous.code, "ambiguous_entry");
    assert!(ambiguous.message.contains("kubernetes-in-action-book, kubernetes-the-hard-way"));
    assert_eq!(ops::resolve(&s, "piano", false).unwrap_err().code, "unknown_entry");

    // Archived entries are hidden from matching but keep their history.
    let guitar = ops::resolve(&s, "guitar", false).unwrap();
    ops::set_archived(&s, &ctx, &guitar.id, true).unwrap();
    assert_eq!(ops::resolve(&s, "guitar", false).unwrap_err().code, "unknown_entry");
    assert_eq!(ops::resolve(&s, "guitar", true).unwrap().id, guitar.id);

    // Rename: history follows the id.
    let renamed = ops::edit_entry(
        &s,
        &ctx,
        &guitar.id,
        ops::EntryEdit { name: Some("bass".into()), add_tags: vec!["Low End".into()], remove_tags: vec!["music".into()], notes_dir: None },
    )
    .unwrap();
    assert_eq!((renamed.slug.as_str(), renamed.tags), ("bass", vec!["low-end".to_string()]));
}

#[test]
fn deleting_and_merging_entries() {
    let (s, ctx) = setup();
    let a = ops::add_entry(&s, &ctx, "a", &["x".into()], None).unwrap();
    let b = ops::add_entry(&s, &ctx, "b", &["y".into()], None).unwrap();
    ops::add_interval(&s, &ctx, &a.id, ctx.now - 3 * HOUR, ctx.now - 2 * HOUR).unwrap();
    timer::start(&s, &ctx, &a, None).unwrap();

    assert_eq!(ops::merge_entries(&s, &ctx, &a.id, &b.id).unwrap(), 2);
    assert_eq!(s.intervals_of(&b.id).unwrap().len(), 2);
    assert_eq!(s.state().unwrap().current_entry_id, Some(b.id.clone()));
    assert_eq!(s.entry(&b.id).unwrap().unwrap().tags, vec!["x", "y"]);
    assert!(s.entry(&a.id).unwrap().unwrap().deleted);

    ops::delete_entry(&s, &ctx, &b.id).unwrap();
    assert!(s.intervals().unwrap().is_empty());
    assert_eq!(status(&s, &ctx).unwrap().state, TimerState::Idle);
}

#[test]
fn sessions_join_intervals_closer_than_the_gap() {
    let (s, ctx) = setup();
    let a = ops::add_entry(&s, &ctx, "a", &[], None).unwrap();
    let base = ctx.now - 8 * HOUR;
    ops::add_interval(&s, &ctx, &a.id, base, base + 30 * MIN).unwrap();
    // A 29 minute gap continues the session, a 30 minute gap starts a new one.
    ops::add_interval(&s, &ctx, &a.id, base + 59 * MIN, base + 90 * MIN).unwrap();
    ops::add_interval(&s, &ctx, &a.id, base + 120 * MIN, base + 150 * MIN).unwrap();
    let sessions = stats::sessions(&s.intervals().unwrap(), ctx.cfg.session_gap_ms(), ctx.now);
    assert_eq!(sessions.len(), 2);
    assert_eq!((sessions[0].intervals, sessions[0].seconds), (2, 61 * 60));
    assert_eq!(sessions[1].seconds, 30 * 60);
}

#[test]
fn streaks_follow_logical_days() {
    let (s, _) = setup();
    let ctx = at("2026-11-28T10:00");
    let a = ops::add_entry(&s, &ctx, "a", &[], None).unwrap();
    let add = |start: &str, minutes: i64| {
        let start = parse::time(start, ctx.now, &ctx.tz).unwrap();
        ops::add_interval(&s, &ctx, &a.id, start, start + minutes * MIN).unwrap();
    };
    add("2026-11-24T20:00", 30);
    add("2026-11-25T20:00", 30);
    // 01:30 on the 27th is still the 26th: the day starts at 04:00.
    add("2026-11-27T01:30", 30);
    add("2026-11-27T20:00", 30);
    // Three minutes is under the streak minimum of five.
    add("2026-11-22T20:00", 3);

    let stats = stats::compute(&Data::load(&s).unwrap(), &ctx, &Scope::All, Range::D7);
    // Today (the 28th) has nothing yet, which does not break the streak.
    assert_eq!((stats.streak.current, stats.streak.longest), (4, 4));
    assert_eq!(stats.totals.active_days, 4);
    assert_eq!(stats.totals.today_seconds, 0);
    let by_date: Vec<(&str, i64)> = stats.days.iter().map(|d| (d.date.as_str(), d.seconds)).collect();
    assert_eq!(
        by_date,
        vec![
            ("2026-11-22", 180),
            ("2026-11-23", 0),
            ("2026-11-24", 1800),
            ("2026-11-25", 1800),
            ("2026-11-26", 1800),
            ("2026-11-27", 1800),
            ("2026-11-28", 0),
        ]
    );

    // A day later with nothing tracked on the 28th, the streak is over.
    let next = later(&ctx, 24 * HOUR);
    let stats = stats::compute(&Data::load(&s).unwrap(), &next, &Scope::All, Range::D7);
    assert_eq!((stats.streak.current, stats.streak.longest), (0, 4));

    // The same instants bucket differently in another timezone.
    let tokyo = Ctx::new(ctx.now, TimeZone::fixed(jiff::tz::offset(9)), Config::default());
    let stats = stats::compute(&Data::load(&s).unwrap(), &tokyo, &Scope::All, Range::D7);
    let seconds = |date: &str| stats.days.iter().find(|d| d.date == date).unwrap().seconds;
    assert_eq!((seconds("2026-11-25"), seconds("2026-11-26"), seconds("2026-11-27")), (1800, 0, 3600));
}

#[test]
fn an_interval_across_the_day_boundary_is_split_only_in_stats() {
    let (s, ctx) = setup();
    let a = ops::add_entry(&s, &ctx, "a", &[], None).unwrap();
    let start = parse::time("2026-11-27T03:00", ctx.now, &ctx.tz).unwrap();
    ops::add_interval(&s, &ctx, &a.id, start, start + 3 * HOUR).unwrap();
    assert_eq!(s.intervals().unwrap().len(), 1);
    let stats = stats::compute(&Data::load(&s).unwrap(), &ctx, &Scope::Entry(a.id), Range::D7);
    let seconds = |date: &str| stats.days.iter().find(|d| d.date == date).unwrap().seconds;
    assert_eq!((seconds("2026-11-26"), seconds("2026-11-27")), (3600, 7200));
}

#[test]
fn overlaps_count_once_overall_and_fully_per_entry() {
    let (s, ctx) = setup();
    let a = ops::add_entry(&s, &ctx, "a", &["t".into()], None).unwrap();
    let b = ops::add_entry(&s, &ctx, "b", &["t".into()], None).unwrap();
    let base = ctx.now - 3 * HOUR;
    ops::add_interval(&s, &ctx, &a.id, base, base + HOUR).unwrap();
    // Only a sync merge can produce an overlap, so write it the way sync does.
    let mut other = s.intervals().unwrap()[0].clone();
    other.id = snip_core::model::new_id();
    other.entry_id = b.id.clone();
    other.start = base + 30 * MIN;
    other.end = Some(base + 90 * MIN);
    s.write(&Record::Interval(other), false).unwrap();

    let data = Data::load(&s).unwrap();
    let all = stats::compute(&data, &ctx, &Scope::All, Range::D7);
    assert_eq!(all.totals.range_seconds, 90 * 60);
    assert_eq!(all.by_entry.iter().map(|e| e.seconds).collect::<Vec<_>>(), vec![3600, 3600]);
    assert_eq!(stats::compute(&data, &ctx, &Scope::Tag("t".into()), Range::D7).totals.range_seconds, 90 * 60);
    assert_eq!(stats::conflicts(&data.intervals, ctx.now).len(), 2);
    assert_eq!(status(&s, &ctx).unwrap().today_seconds, 90 * 60);
}

#[test]
fn goals_keep_their_history() {
    let (s, _) = setup();
    let day1 = at("2026-11-25T12:00");
    let a = ops::add_entry(&s, &day1, "a", &["music".into()], None).unwrap();
    ops::set_goal(&s, &day1, TargetKind::Entry, &a.id, Period::Day, 60).unwrap();
    let add = |ctx: &Ctx, start: &str, minutes: i64| {
        let start = parse::time(start, ctx.now, &ctx.tz).unwrap();
        ops::add_interval(&s, ctx, &a.id, start, start + minutes * MIN).unwrap();
    };
    let now = at("2026-11-28T12:00");
    add(&now, "2026-11-25T13:00", 60);
    add(&now, "2026-11-26T13:00", 70);
    add(&now, "2026-11-27T13:00", 65);
    add(&now, "2026-11-28T10:00", 20);

    let progress = |ctx: &Ctx| stats::compute(&Data::load(&s).unwrap(), ctx, &Scope::Entry(a.id.clone()), Range::D30).goal.unwrap();
    let p = progress(&now);
    assert_eq!((p.target_seconds, p.done_seconds, p.met, p.streak), (3600, 1200, false, Some(3)));
    assert_eq!(status(&s, &now).unwrap().goal, None, "status only reports the goal of the current entry");

    // Raising the target does not rewrite the days already judged.
    ops::set_goal(&s, &now, TargetKind::Entry, &a.id, Period::Day, 120).unwrap();
    let p = progress(&now);
    assert_eq!((p.target_seconds, p.met, p.streak), (7200, false, Some(3)));
    assert_eq!(s.goals().unwrap().len(), 2);

    // A met daily goal is level 4 on the heatmap; the rest share 1 to 3.
    let stats = stats::compute(&Data::load(&s).unwrap(), &now, &Scope::Entry(a.id.clone()), Range::D7);
    let levels: Vec<u8> = stats.days.iter().map(|d| d.level).collect();
    assert_eq!(levels, vec![0, 0, 0, 1, 3, 2, 1]);

    // A weekly goal on a tag, seen through the running entry's status.
    ops::set_goal(&s, &now, TargetKind::Tag, "music", Period::Week, 5 * 60).unwrap();
    ops::clear_goal(&s, &now, TargetKind::Entry, &a.id).unwrap();
    timer::start(&s, &now, &a, None).unwrap();
    let st = status(&s, &later(&now, 10 * MIN)).unwrap();
    let goal = st.goal.unwrap();
    assert_eq!((goal.period, goal.target_seconds, goal.done_seconds, goal.met), (Period::Week, 18000, (215 + 10) * 60, false));
}

#[test]
fn heatmap_levels_are_quartiles_without_a_goal() {
    let (s, ctx) = setup();
    let a = ops::add_entry(&s, &ctx, "a", &[], None).unwrap();
    for (day, minutes) in [(1, 10), (2, 20), (3, 30), (4, 40)] {
        let start = ctx.now - day * 24 * HOUR;
        ops::add_interval(&s, &ctx, &a.id, start, start + minutes * MIN).unwrap();
    }
    let stats = stats::compute(&Data::load(&s).unwrap(), &ctx, &Scope::All, Range::D7);
    let levels: Vec<u8> = stats.days.iter().map(|d| d.level).collect();
    assert_eq!(levels, vec![0, 0, 4, 3, 2, 1, 0]);
}

#[test]
fn pomodoro_suggests_and_waits() {
    let (s, ctx) = setup();
    let a = ops::add_entry(&s, &ctx, "a", &[], None).unwrap();
    timer::start(&s, &ctx, &a, None).unwrap();
    assert!(status(&s, &ctx).unwrap().pomodoro.is_none());
    pomodoro::enable(&s, &ctx).unwrap();

    let p = status(&s, &later(&ctx, 10 * MIN)).unwrap().pomodoro.unwrap();
    assert_eq!((p.phase, p.remaining_seconds, p.due), (Phase::Work, 15 * 60, false));
    assert_eq!(pomodoro::skip(&s, &later(&ctx, 10 * MIN)).unwrap_err().kind, Kind::Nothing);

    // Overdue: the timer keeps running and the overrun shows as negative.
    let due = later(&ctx, 28 * MIN + 12_000);
    let st = status(&s, &due).unwrap();
    let p = st.pomodoro.unwrap();
    assert_eq!((p.remaining_seconds, p.due, st.state), (-192, true, TimerState::Running));

    // Confirming the break pauses the timer; break time is not recorded.
    assert_eq!(pomodoro::confirm(&s, &due).unwrap(), Phase::Break);
    let on_break = later(&due, 6 * MIN);
    let st = status(&s, &on_break).unwrap();
    let p = st.pomodoro.unwrap();
    assert_eq!((st.state, p.phase, p.remaining_seconds, p.due, p.completed), (TimerState::Paused, Phase::Break, -60, true, 1));
    assert_eq!(st.today_seconds, 28 * 60 + 12);

    // Confirming again resumes into a fresh work phase.
    assert_eq!(pomodoro::confirm(&s, &on_break).unwrap(), Phase::Work);
    let st = status(&s, &later(&on_break, MIN)).unwrap();
    assert_eq!((st.state, st.pomodoro.unwrap().remaining_seconds), (TimerState::Running, 24 * 60));

    // A paused work phase does not run down.
    let paused = later(&on_break, 5 * MIN);
    timer::pause(&s, &paused).unwrap();
    assert_eq!(status(&s, &later(&paused, HOUR)).unwrap().pomodoro.unwrap().remaining_seconds, 20 * 60);
    timer::resume(&s, &later(&paused, HOUR)).unwrap();

    // Skipping a due break counts the pomodoro and starts the next one.
    let mut now = later(&paused, HOUR + 21 * MIN);
    for expected in 2..=4 {
        assert_eq!(pomodoro::skip(&s, &now).unwrap(), Phase::Work);
        assert_eq!(s.state().unwrap().completed, expected);
        now = later(&now, 26 * MIN);
    }
    // The break after the fourth pomodoro is the long one. It was skipped; the
    // fifth is due now and its break is a short one again.
    pomodoro::confirm(&s, &now).unwrap();
    assert_eq!(status(&s, &now).unwrap().pomodoro.unwrap().remaining_seconds, 5 * 60);

    pomodoro::disable(&s, &now).unwrap();
    assert_eq!(s.state().unwrap().mode, Mode::Countup);
}

#[test]
fn the_fourth_break_is_long() {
    let (s, ctx) = setup();
    let a = ops::add_entry(&s, &ctx, "a", &[], None).unwrap();
    timer::start(&s, &ctx, &a, None).unwrap();
    pomodoro::enable(&s, &ctx).unwrap();
    let mut now = ctx;
    for _ in 0..3 {
        now = later(&now, 25 * MIN);
        pomodoro::skip(&s, &now).unwrap();
    }
    now = later(&now, 25 * MIN);
    pomodoro::confirm(&s, &now).unwrap();
    assert_eq!(status(&s, &now).unwrap().pomodoro.unwrap().remaining_seconds, 15 * 60);
}

#[test]
fn export_import_and_restore() {
    let (s, ctx) = setup();
    let a = ops::add_entry(&s, &ctx, "a", &["x".into()], None).unwrap();
    ops::add_interval(&s, &ctx, &a.id, ctx.now - 2 * HOUR, ctx.now - HOUR).unwrap();
    ops::set_goal(&s, &ctx, TargetKind::Entry, &a.id, Period::Day, 30).unwrap();
    timer::start(&s, &ctx, &a, None).unwrap();
    let file = export::export(&s, &ctx).unwrap();
    let json = serde_json::to_string(&file).unwrap();
    assert_eq!(serde_json::from_str::<export::Export>(&json).unwrap(), file);

    // Importing your own export changes nothing.
    assert_eq!(export::import_merge(&s, &ctx, &file).unwrap(), 0);

    // Into an empty database it brings everything, running timer included.
    let other = Store::memory().unwrap();
    assert_eq!(export::import_merge(&other, &ctx, &file).unwrap(), 5);
    let mut copy = export::export(&other, &ctx).unwrap();
    copy.exported_at = file.exported_at.clone();
    assert_eq!(copy, file);
    assert_eq!(other.dirty().unwrap().len(), 5, "imported records still have to be pushed");

    // Later changes are undone by restoring the snapshot.
    let next = later(&ctx, HOUR);
    let b = ops::add_entry(&s, &next, "b", &[], None).unwrap();
    timer::start(&s, &next, &b, None).unwrap();
    ops::delete_entry(&s, &next, &a.id).unwrap();
    assert!(export::restore(&s, next.now, &file).unwrap() > 0);
    let mut back = export::export(&s, &ctx).unwrap();
    let strip = |e: &mut export::Export| {
        let zero = snip_core::hlc::Stamp::zero();
        e.entries.iter_mut().for_each(|x| x.updated_at = zero.clone());
        e.intervals.iter_mut().for_each(|x| x.updated_at = zero.clone());
        e.goals.iter_mut().for_each(|x| x.updated_at = zero.clone());
        e.state.updated_at = zero.clone();
    };
    let mut want = file.clone();
    strip(&mut back);
    strip(&mut want);
    assert_eq!(back, want);
    assert!(s.entry(&b.id).unwrap().unwrap().deleted);

    // A file is validated as a whole before anything is written.
    let mut broken = file.clone();
    broken.intervals[0].entry_id = "missing".into();
    let empty = Store::memory().unwrap();
    assert_eq!(export::import_replace(&empty, &ctx, &broken).unwrap_err().code, "invalid_import");
    assert!(empty.entries_all().unwrap().is_empty());
}

#[test]
fn status_reports_the_running_entry() {
    let (s, ctx) = setup();
    let book = ops::add_entry(&s, &ctx, "kubernetes in action book", &["learning".into()], None).unwrap();
    let guitar = ops::add_entry(&s, &ctx, "guitar", &[], None).unwrap();
    ops::set_goal(&s, &ctx, TargetKind::Entry, &book.id, Period::Day, 60).unwrap();
    ops::add_interval(&s, &ctx, &guitar.id, ctx.now - 3 * HOUR, ctx.now - 150 * MIN).unwrap();
    ops::add_interval(&s, &ctx, &book.id, ctx.now - 80 * MIN, ctx.now - 50 * MIN).unwrap();
    timer::start(&s, &later(&ctx, -40 * MIN), &book, None).unwrap();

    let st = status(&s, &later(&ctx, 140_000)).unwrap();
    assert_eq!(st.state, TimerState::Running);
    assert_eq!(st.interval_started_at.as_deref(), Some("2026-11-28T09:20:00+02:00"));
    assert_eq!(st.interval_seconds, 2540);
    assert_eq!(st.session_seconds, 2540 + 1800);
    assert_eq!(st.entry_today_seconds, 4340);
    assert_eq!(st.today_seconds, 4340 + 1800);
    let goal = st.goal.unwrap();
    assert_eq!((goal.target_seconds, goal.done_seconds, goal.met), (3600, 4340, true));
    assert!(!st.stale && st.pomodoro.is_none() && st.last_sync_at.is_none());
}

#[test]
fn the_void_is_a_bare_timer() {
    let (s, ctx) = setup();
    assert!(s.entries().unwrap().is_empty());
    let void = ops::void_entry(&s, &ctx).unwrap();
    assert_eq!((void.id.as_str(), void.slug.as_str()), (ops::VOID_ID, "void"));
    timer::start(&s, &ctx, &void, None).unwrap();
    let st = status(&s, &later(&ctx, 10 * MIN)).unwrap();
    assert_eq!((st.state, st.entry.unwrap().name.as_str(), st.today_seconds), (TimerState::Running, "void", 600));

    // It is the same entry every time, and it keeps its name.
    assert_eq!(ops::void_entry(&s, &ctx).unwrap().id, void.id);
    assert_eq!(s.entries().unwrap().len(), 1);
    let rename = ops::EntryEdit { name: Some("misc".into()), add_tags: vec![], remove_tags: vec![], notes_dir: None };
    assert_eq!(ops::edit_entry(&s, &ctx, &void.id, rename).unwrap_err().code, "void_entry");

    // Its time can be given to a real entry afterwards; the void comes back empty.
    let next = later(&ctx, 20 * MIN);
    let book = ops::add_entry(&s, &next, "book", &[], None).unwrap();
    assert_eq!(ops::merge_entries(&s, &next, &void.id, &book.id).unwrap(), 1);
    assert_eq!(s.state().unwrap().current_entry_id, Some(book.id.clone()));
    let again = ops::void_entry(&s, &next).unwrap();
    assert_eq!(again.id, ops::VOID_ID);
    assert!(s.intervals_of(&again.id).unwrap().is_empty());
}
