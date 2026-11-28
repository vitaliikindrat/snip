//! Screens against stored snapshots (`SNIP_UPDATE_SNAPSHOTS=1` rewrites
//! them), and key flows against the database.

use super::state::{HistRow, InputKind, Mode, Tui, View};
use crate::app::App;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jiff::tz::TimeZone;
use ratatui::{backend::TestBackend, Terminal};
use snip_core::{
    model::{Period, TargetKind},
    ops, parse, pomodoro,
    timer::{self, TimerState},
    Config, Ctx, Store,
};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;

fn tz() -> TimeZone {
    TimeZone::fixed(jiff::tz::offset(2))
}

fn at(local: &str) -> i64 {
    parse::time(local, 0, &tz()).unwrap()
}

/// An app in a fresh directory, at 10:00 on Saturday 2026-11-28.
fn app_with(cfg: Config) -> App {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir =
        std::env::temp_dir().join(format!("snip-tui-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    App::fixed(&dir, cfg, tz(), at("2026-11-28T10:00"))
}

fn empty() -> App {
    app_with(Config::default())
}

/// A few weeks of history, a goal, an archived entry, and a timer running
/// since 09:20.
fn seeded() -> App {
    let app = empty();
    let s = app.store().unwrap();
    let ctx = app.ctx();
    let book = ops::add_entry(&s, &ctx, "kubernetes in action book", &["learning".into()], None).unwrap();
    let guitar = ops::add_entry(&s, &ctx, "guitar", &["music".into()], None).unwrap();
    let run = ops::add_entry(&s, &ctx, "run", &["health".into()], None).unwrap();
    let old = ops::add_entry(&s, &ctx, "old project", &[], None).unwrap();
    let add = |entry: &snip_core::model::Entry, start: &str, minutes: i64| {
        let start = at(start);
        ops::add_interval(&s, &ctx, &entry.id, start, start + minutes * MIN).unwrap();
    };
    add(&old, "2026-09-14T10:00", 180);
    add(&book, "2026-11-10T19:00", 50);
    add(&book, "2026-11-12T19:00", 30);
    add(&guitar, "2026-11-14T18:00", 45);
    add(&run, "2026-11-15T07:30", 40);
    add(&book, "2026-11-24T19:00", 70);
    add(&guitar, "2026-11-25T18:00", 30);
    add(&book, "2026-11-25T19:00", 65);
    add(&book, "2026-11-26T19:00", 90);
    add(&run, "2026-11-27T07:30", 35);
    add(&book, "2026-11-27T20:00", 60);
    add(&book, "2026-11-27T21:10", 25);
    add(&guitar, "2026-11-28T08:00", 40);
    ops::set_archived(&s, &ctx, &old.id, true).unwrap();
    let earlier = Ctx::new(at("2026-11-20T12:00"), tz(), Config::default());
    ops::set_goal(&s, &earlier, TargetKind::Entry, &book.id, Period::Day, 60).unwrap();
    let start = Ctx::new(at("2026-11-28T09:20"), tz(), Config::default());
    timer::start(&s, &start, &book, None).unwrap();
    app
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// Presses keys: single characters, or `enter`, `esc`, `space`, `tab`, `backspace`, `ctrl-u`.
fn press(tui: &mut Tui, app: &App, keys: &[&str]) {
    for name in keys {
        let event = match *name {
            "enter" => key(KeyCode::Enter),
            "esc" => key(KeyCode::Esc),
            "space" => key(KeyCode::Char(' ')),
            "tab" => key(KeyCode::Tab),
            "backspace" => key(KeyCode::Backspace),
            "ctrl-u" => KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            other => key(KeyCode::Char(other.chars().next().unwrap())),
        };
        tui.handle_key(app, event);
    }
}

fn typed(tui: &mut Tui, app: &App, text: &str) {
    for c in text.chars() {
        tui.handle_key(app, key(KeyCode::Char(c)));
    }
}

fn screen(tui: &Tui, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| tui.draw(frame)).unwrap();
    let buffer = terminal.backend().buffer();
    let mut out = String::new();
    for row in buffer.content().chunks(width as usize) {
        let line: String = row.iter().map(|cell| cell.symbol()).collect();
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn snapshot(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tui/snapshots").join(format!("{name}.txt"));
    if std::env::var_os("SNIP_UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("no snapshot {}; run with SNIP_UPDATE_SNAPSHOTS=1", path.display()));
    assert!(expected == actual, "screen {name} changed.\n--- expected\n{expected}\n--- actual\n{actual}");
}

/// Moves the Home selection to an entry.
fn select(tui: &mut Tui, app: &App, slug: &str) {
    press(tui, app, &["g", "g"]);
    for _ in 0..tui.home.len() {
        if tui.selected().is_some_and(|e| e.slug == slug) {
            return;
        }
        press(tui, app, &["j"]);
    }
    panic!("no entry {slug} on Home");
}

fn message(tui: &Tui) -> &str {
    tui.message.as_ref().map_or("", |m| m.0.as_str())
}

#[test]
fn home() {
    let app = seeded();
    let tui = Tui::new(&app).unwrap();
    snapshot("home", &screen(&tui, 130, 29));
}

#[test]
fn home_with_archived_and_help() {
    let app = seeded();
    let mut tui = Tui::new(&app).unwrap();
    press(&mut tui, &app, &["space"]);
    snapshot("leader", &screen(&tui, 100, 26));
    press(&mut tui, &app, &["a"]);
    snapshot("home_archived", &screen(&tui, 100, 26));
    press(&mut tui, &app, &["space", "?"]);
    snapshot("help", &screen(&tui, 100, 34));
    press(&mut tui, &app, &["x"]);
    assert!(matches!(tui.mode, Mode::Normal));
}

#[test]
fn history() {
    let app = seeded();
    let mut tui = Tui::new(&app).unwrap();
    press(&mut tui, &app, &["g", "h"]);
    assert_eq!(tui.view, View::History);
    snapshot("history", &screen(&tui, 130, 29));
    press(&mut tui, &app, &["v"]);
    snapshot("history_sessions", &screen(&tui, 100, 26));
}

#[test]
fn stats() {
    let app = seeded();
    let mut tui = Tui::new(&app).unwrap();
    press(&mut tui, &app, &["g", "s"]);
    snapshot("stats", &screen(&tui, 130, 29));
    // A day back and a week back, then the entry scope with its goal, over 7 days.
    press(&mut tui, &app, &["k", "h", "tab", "tab", "tab", "tab", "tab", "1"]);
    assert_eq!(tui.cursor.to_string(), "2026-11-20");
    snapshot("stats_entry", &screen(&tui, 100, 30));
    snapshot("stats_narrow", &screen(&tui, 64, 30));

    // Enter opens the day under the cursor in History, on its newest interval.
    press(&mut tui, &app, &["tab", "g", "e", "k"]);
    assert_eq!(tui.cursor.to_string(), "2026-11-27");
    press(&mut tui, &app, &["enter"]);
    assert_eq!(tui.view, View::History);
    let HistRow::Interval { interval, .. } = &tui.history[tui.history_selected] else { panic!("no interval") };
    assert_eq!(interval.start, at("2026-11-27T21:10"));
    // A day with nothing says so and stays.
    press(&mut tui, &app, &["g", "s", "k", "k", "k", "k", "enter"]);
    assert_eq!((tui.view, message(&tui)), (View::Stats, "nothing tracked on Mon 23 Nov"));
}

#[test]
fn zen() {
    let mut app = seeded();
    let mut tui = Tui::new(&app).unwrap();
    app.set_now(at("2026-11-28T10:02") + 10_000);
    press(&mut tui, &app, &["z"]);
    assert!(tui.zen);
    tui.tick(&app);
    snapshot("zen_running", &screen(&tui, 130, 29));

    // Only pause, break, note and leave do anything here.
    press(&mut tui, &app, &["s", "d", "q", "a"]);
    assert!(tui.zen && !tui.quit && tui.status.state == TimerState::Running);
    press(&mut tui, &app, &["p"]);
    assert_eq!(tui.status.state, TimerState::Paused);
    snapshot("zen_paused", &screen(&tui, 80, 24));
    press(&mut tui, &app, &["p", "esc"]);
    assert!(!tui.zen && tui.status.state == TimerState::Running);
}

#[test]
fn zen_pomodoro() {
    let mut app = seeded();
    let mut tui = Tui::new(&app).unwrap();
    press(&mut tui, &app, &["space", "p"]);
    assert_eq!(message(&tui), "pomodoro on");
    press(&mut tui, &app, &["z"]);
    app.set_now(at("2026-11-28T10:12"));
    tui.tick(&app);
    snapshot("zen_pomodoro", &screen(&tui, 80, 24));
    assert!(tui.pending_notify.is_none());

    // Due: one notification, the overrun under the clock, nothing else happens.
    app.set_now(at("2026-11-28T10:28") + 12_000);
    tui.tick(&app);
    assert_eq!(tui.pending_notify.take().as_deref(), Some("Pomodoro done: time for a break"));
    tui.tick(&app);
    assert!(tui.pending_notify.is_none(), "one notification per due phase");
    assert_eq!(tui.status.state, TimerState::Running);
    snapshot("zen_pomodoro_due", &screen(&tui, 130, 29));

    // `b` takes the break, which pauses; `b` again goes back to work.
    press(&mut tui, &app, &["b"]);
    assert_eq!(tui.status.state, TimerState::Paused);
    app.set_now(at("2026-11-28T10:30"));
    tui.tick(&app);
    snapshot("zen_break", &screen(&tui, 80, 24));
    press(&mut tui, &app, &["b"]);
    assert_eq!(tui.status.state, TimerState::Running);
}

#[test]
fn small_terminals_drop_the_detail_pane_then_everything_but_the_status() {
    let app = seeded();
    let tui = Tui::new(&app).unwrap();
    snapshot("home_no_detail", &screen(&tui, 56, 14));
    snapshot("status_only", &screen(&tui, 38, 6));
    // Nothing panics on the way down to nothing.
    for (w, h) in [(1, 1), (10, 2), (39, 8), (40, 8), (59, 16), (60, 15), (200, 60)] {
        screen(&tui, w, h);
    }
    let mut tui = tui;
    for view in ["h", "s"] {
        press(&mut tui, &app, &["g", view]);
        for (w, h) in [(40, 8), (45, 12), (60, 16), (72, 20)] {
            screen(&tui, w, h);
        }
    }
    press(&mut tui, &app, &["z"]);
    screen(&tui, 40, 8);
}

#[test]
fn add_start_pause_undo() {
    let mut app = empty();
    let mut tui = Tui::new(&app).unwrap();
    snapshot("home_empty", &screen(&tui, 80, 20));
    press(&mut tui, &app, &["a"]);
    typed(&mut tui, &app, "piano practise #music");
    snapshot("input", &screen(&tui, 80, 20));
    press(&mut tui, &app, &["enter"]);
    let entry = tui.selected().unwrap().clone();
    assert_eq!((entry.name.as_str(), entry.tags.clone()), ("piano practise", vec!["music".to_string()]));

    press(&mut tui, &app, &["enter"]);
    assert_eq!(tui.status.state, TimerState::Running);
    app.set_now(app.now() + 10 * MIN);
    assert!(tui.tick(&app));
    assert_eq!(tui.status.session_seconds, 600);
    assert_eq!(tui.farewell().as_deref(), Some("running: piano practise 10:00"));

    press(&mut tui, &app, &["p"]);
    assert_eq!(tui.status.state, TimerState::Paused);
    assert!(tui.farewell().is_none());
    press(&mut tui, &app, &["u"]);
    assert_eq!(tui.status.state, TimerState::Running);
    press(&mut tui, &app, &["u"]);
    assert_eq!(tui.status.state, TimerState::Idle);
    press(&mut tui, &app, &["u"]);
    assert!(tui.selected().is_none());
    press(&mut tui, &app, &["u"]);
    assert_eq!(message(&tui), "nothing to undo");

    // Escape cancels a field without touching anything.
    press(&mut tui, &app, &["a"]);
    typed(&mut tui, &app, "never");
    press(&mut tui, &app, &["esc"]);
    assert!(app.store().unwrap().entries().unwrap().is_empty());
}

#[test]
fn filter_by_name_and_tag() {
    let app = seeded();
    let mut tui = Tui::new(&app).unwrap();
    assert_eq!(tui.home.len(), 3);
    press(&mut tui, &app, &["/"]);
    typed(&mut tui, &app, "gui");
    assert_eq!(tui.home.len(), 1, "the list narrows while typing");
    press(&mut tui, &app, &["esc"]);
    assert_eq!(tui.home.len(), 3);

    press(&mut tui, &app, &["/"]);
    typed(&mut tui, &app, "#learn");
    press(&mut tui, &app, &["enter"]);
    assert_eq!(tui.selected().unwrap().slug, "kubernetes-in-action-book");
    press(&mut tui, &app, &["g", "h"]);
    assert_eq!(tui.history.len(), 8, "history follows the same filter");
    press(&mut tui, &app, &["esc"]);
    assert_eq!(tui.history.len(), 14);
}

#[test]
fn entry_edits_and_goal() {
    let app = seeded();
    let mut tui = Tui::new(&app).unwrap();
    let store = app.store().unwrap();
    // Most recent first: the running entry (the book), then guitar from this morning, then run.
    assert_eq!(tui.selected().unwrap().slug, "kubernetes-in-action-book");
    let order: Vec<&str> = tui.home.iter().map(|&i| tui.summaries[i].slug.as_str()).collect();
    assert_eq!(order, ["kubernetes-in-action-book", "guitar", "run"]);
    select(&mut tui, &app, "guitar");
    let id = tui.selected().unwrap().id.clone();

    press(&mut tui, &app, &["G"]);
    typed(&mut tui, &app, "2h30m weekly");
    press(&mut tui, &app, &["enter"]);
    let goal = ops::current_goal(&store.goals().unwrap(), TargetKind::Entry, &id).unwrap();
    assert_eq!((goal.minutes, goal.period), (150, Period::Week));
    // The field shows the goal in force; emptying it clears the goal.
    press(&mut tui, &app, &["G"]);
    assert!(matches!(&tui.mode, Mode::Input(i) if i.text == "2h30m weekly"));
    press(&mut tui, &app, &["ctrl-u", "enter"]);
    assert!(ops::current_goal(&store.goals().unwrap(), TargetKind::Entry, &id).is_none());

    press(&mut tui, &app, &["r", "ctrl-u"]);
    typed(&mut tui, &app, "bass");
    press(&mut tui, &app, &["enter", "t"]);
    typed(&mut tui, &app, " low-end");
    press(&mut tui, &app, &["enter"]);
    let entry = store.entry(&id).unwrap().unwrap();
    assert_eq!((entry.name.as_str(), entry.tags.clone()), ("bass", vec!["low-end".to_string(), "music".to_string()]));
    assert_eq!(tui.selected().unwrap().id, id, "the selection follows the entry through a rename");

    press(&mut tui, &app, &["A"]);
    assert_eq!(tui.home.len(), 2);
    press(&mut tui, &app, &["u"]);
    assert_eq!(tui.home.len(), 3);

    // Delete asks first.
    select(&mut tui, &app, "bass");
    press(&mut tui, &app, &["d"]);
    snapshot("confirm", &screen(&tui, 100, 26));
    press(&mut tui, &app, &["n"]);
    assert!(!store.entry(&id).unwrap().unwrap().deleted);
    press(&mut tui, &app, &["d", "y"]);
    assert!(store.entry(&id).unwrap().unwrap().deleted);
    press(&mut tui, &app, &["u"]);
    assert!(!store.entry(&id).unwrap().unwrap().deleted);
    assert_eq!(store.intervals_of(&id).unwrap().len(), 3);
}

#[test]
fn history_add_edit_delete() {
    let app = seeded();
    let mut tui = Tui::new(&app).unwrap();
    let store = app.store().unwrap();
    press(&mut tui, &app, &["g", "h", "a", "ctrl-u"]);
    typed(&mut tui, &app, "run, 06:00, 45m");
    press(&mut tui, &app, &["enter"]);
    assert_eq!(message(&tui), "interval added on run");
    assert_eq!(tui.history.len(), 15);

    // Newest first: the running interval, the guitar at 08:00, then the new run.
    // The editor opens on the end; tab walks entry, start, end.
    press(&mut tui, &app, &["j", "j", "e"]);
    let Mode::EditInterval(form) = &tui.mode else { panic!("no editor") };
    assert_eq!(form.fields, ["run", "2026-11-28 06:00", "2026-11-28 06:45"]);
    assert_eq!(form.active, 2);
    snapshot("history_edit", &screen(&tui, 130, 29));
    press(&mut tui, &app, &["tab", "ctrl-u"]);
    typed(&mut tui, &app, "guitar");
    press(&mut tui, &app, &["tab", "backspace", "backspace"]);
    typed(&mut tui, &app, "10");
    press(&mut tui, &app, &["enter"]);
    assert_eq!(message(&tui), "interval updated");
    assert!(matches!(tui.mode, Mode::Normal));
    let guitar = ops::resolve(&store, "guitar", false).unwrap();
    let moved =
        store.intervals_of(&guitar.id).unwrap().into_iter().find(|i| i.start == at("2026-11-28T06:10")).unwrap();
    assert_eq!(moved.end, Some(at("2026-11-28T06:45")));

    // An overlapping edit is refused with the conflict named, and stays open to be fixed.
    press(&mut tui, &app, &["e", "ctrl-u"]);
    typed(&mut tui, &app, "08:30");
    assert!(tui
        .check_form(match &tui.mode {
            Mode::EditInterval(f) => f,
            _ => panic!(),
        })
        .is_err());
    press(&mut tui, &app, &["enter"]);
    assert!(message(&tui).starts_with("that overlaps guitar"), "{}", message(&tui));
    assert!(matches!(tui.mode, Mode::EditInterval(_)));
    // The message names the other interval by its id, which no snapshot can hold.
    tui.message = None;
    snapshot("history_edit_overlap", &screen(&tui, 130, 29));
    // Saving an untouched form changes nothing; escape leaves.
    press(&mut tui, &app, &["esc", "e", "enter"]);
    assert_eq!(message(&tui), "nothing changed");
    press(&mut tui, &app, &["e", "esc"]);
    assert!(matches!(tui.mode, Mode::Normal));
    // A running interval has no end to edit: tab skips it.
    press(&mut tui, &app, &["g", "g", "e"]);
    let Mode::EditInterval(form) = &tui.mode else { panic!("no editor") };
    assert_eq!((form.fields[2].as_str(), form.active, form.running), ("now", 1, true));
    press(&mut tui, &app, &["tab", "tab"]);
    assert!(matches!(&tui.mode, Mode::EditInterval(f) if f.active == 1));
    press(&mut tui, &app, &["esc", "j", "j"]);

    press(&mut tui, &app, &["d", "y"]);
    assert_eq!(tui.history.len(), 14);

    press(&mut tui, &app, &["u"]);
    assert_eq!(tui.history.len(), 15);
}

#[test]
fn forgotten_timer_prompt() {
    let mut app = empty();
    let s = app.store().unwrap();
    let entry = ops::add_entry(&s, &app.ctx(), "guitar", &[], None).unwrap();
    timer::start(&s, &app.ctx(), &entry, None).unwrap();
    let started = app.now();
    app.set_now(started + 9 * HOUR);

    let mut tui = Tui::new(&app).unwrap();
    assert!(matches!(tui.mode, Mode::Stale));
    snapshot("stale", &screen(&tui, 80, 20));
    // Stop at a typed time, prefilled with start + stale_after.
    press(&mut tui, &app, &["t"]);
    let Mode::Input(input) = &tui.mode else { panic!("no time field") };
    assert_eq!((&input.kind, input.text.as_str()), (&InputKind::StaleAt, "2026-11-28T14:00"));
    press(&mut tui, &app, &["backspace", "backspace"]);
    typed(&mut tui, &app, "30");
    press(&mut tui, &app, &["enter"]);
    assert_eq!(s.intervals().unwrap()[0].end, Some(started + 4 * HOUR + 30 * MIN));
    assert_eq!(tui.status.state, TimerState::Idle);

    // Keeping it running changes nothing; stopping now stops now.
    timer::start(&s, &app.ctx(), &entry, None).unwrap();
    app.set_now(app.now() + 5 * HOUR);
    let mut tui = Tui::new(&app).unwrap();
    press(&mut tui, &app, &["k"]);
    assert_eq!(tui.status.state, TimerState::Running);
    let mut tui = Tui::new(&app).unwrap();
    press(&mut tui, &app, &["s"]);
    assert_eq!(s.intervals().unwrap()[1].end, Some(app.now()));
}

#[test]
fn changes_from_another_process_show_up() {
    let app = seeded();
    let mut tui = Tui::new(&app).unwrap();
    assert!(tui.tick(&app), "a running clock redraws every second");
    press(&mut tui, &app, &["s"]);
    assert!(!tui.tick(&app), "nothing to redraw while idle");
    // A `snip start` in another terminal.
    let other = Store::open(&app.db_file).unwrap();
    let guitar = ops::resolve(&other, "guitar", false).unwrap();
    timer::start(&other, &app.ctx(), &guitar, None).unwrap();
    assert!(tui.tick(&app));
    assert_eq!(tui.status.entry.as_ref().unwrap().slug, "guitar");
}

#[test]
fn commands_export_and_import() {
    let app = seeded();
    let mut tui = Tui::new(&app).unwrap();
    let file: PathBuf = app.data_dir.parent().unwrap().join("out.json");
    press(&mut tui, &app, &[":"]);
    typed(&mut tui, &app, &format!("export {}", file.display()));
    press(&mut tui, &app, &["enter"]);
    assert!(message(&tui).starts_with("exported to"), "{}", message(&tui));

    let other = empty();
    let mut tui = Tui::new(&other).unwrap();
    press(&mut tui, &other, &[":"]);
    typed(&mut tui, &other, &format!("import {}", file.display()));
    press(&mut tui, &other, &["enter"]);
    assert_eq!(tui.home.len(), 3);
    assert_eq!(tui.status.state, TimerState::Running);

    press(&mut tui, &other, &[":"]);
    typed(&mut tui, &other, "wat");
    press(&mut tui, &other, &["enter"]);
    assert!(message(&tui).starts_with("unknown command :wat"));
    press(&mut tui, &other, &["space", "s"]);
    assert!(message(&tui).starts_with("no server is configured"));
    assert!(!tui.want_sync);
    press(&mut tui, &other, &[":", "q", "enter"]);
    assert!(tui.quit);
}

#[test]
fn notes_open_in_the_editor_and_ask_about_a_missing_directory() {
    let app = seeded();
    let mut tui = Tui::new(&app).unwrap();
    press(&mut tui, &app, &["n"]);
    let note = tui.pending_edit.take().expect("the event loop is handed a note to open");
    assert!(note.path.ends_with("data/notes/kubernetes-in-action-book/2026-11-28.md"));
    assert_eq!(std::fs::read_to_string(&note.path).unwrap(), "# kubernetes in action book — 2026-11-28\n\n");
    // The user wrote something; the list shows it with a preview.
    std::fs::write(&note.path, "# kubernetes in action book — 2026-11-28\n\nchapter 4: replica sets\n").unwrap();
    tui.edit_done(&app, Ok(true));
    press(&mut tui, &app, &["N"]);
    assert!(matches!(&tui.mode, Mode::Notes(list) if list.items.len() == 1));
    snapshot("notes", &screen(&tui, 100, 26));
    press(&mut tui, &app, &["enter"]);
    assert_eq!(tui.pending_edit.take().unwrap().path, note.path);
    press(&mut tui, &app, &["esc"]);
    assert!(matches!(tui.mode, Mode::Normal));

    // A linked directory that does not exist is never created without asking.
    let s = app.store().unwrap();
    let linked = app.data_dir.parent().unwrap().join("repo/notes");
    let id = tui.selected().unwrap().id.clone();
    let edit = ops::EntryEdit {
        name: None,
        add_tags: vec![],
        remove_tags: vec![],
        notes_dir: Some(Some(linked.display().to_string())),
    };
    ops::edit_entry(&s, &app.ctx(), &id, edit).unwrap();
    tui.reload(&app);
    press(&mut tui, &app, &["n"]);
    assert!(matches!(tui.mode, Mode::NotesDir(..)) && tui.pending_edit.is_none() && !linked.exists());
    press(&mut tui, &app, &["d"]);
    assert!(tui.pending_edit.take().unwrap().path.starts_with(&app.data_dir));
    press(&mut tui, &app, &["n", "c"]);
    assert!(tui.pending_edit.take().unwrap().path.starts_with(&linked));
}

#[test]
fn keys_and_colours_come_from_the_config() {
    let cfg = Config::parse("[keys]\nzen = \"Z\"\nquit = \"x\"\n[theme]\naccent = \"blue\"\n").unwrap();
    let app = app_with(cfg);
    let s = app.store().unwrap();
    let entry = ops::add_entry(&s, &app.ctx(), "guitar", &[], None).unwrap();
    timer::start(&s, &app.ctx(), &entry, None).unwrap();
    let mut tui = Tui::new(&app).unwrap();
    assert_eq!(tui.theme.accent, ratatui::style::Color::Blue);
    press(&mut tui, &app, &["z", "q"]);
    assert!(!tui.zen && !tui.quit, "the old keys are free");
    press(&mut tui, &app, &["Z"]);
    assert!(tui.zen);
    press(&mut tui, &app, &["Z", "x"]);
    assert!(!tui.zen && tui.quit);

    let cfg = Config::parse("[keys]\nzenn = \"Z\"\n").unwrap();
    let tui = Tui::new(&app_with(cfg)).unwrap();
    assert_eq!(message(&tui), "config [keys]: unknown action zenn");
    pomodoro::enable(&s, &app.ctx()).unwrap();
}
