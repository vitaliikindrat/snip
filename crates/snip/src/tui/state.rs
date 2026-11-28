//! The TUI's state and everything a key can do to it. No terminal in here:
//! keys come in through [`Tui::handle_key`], time through `App::now`, and the
//! event loop carries out what cannot be done without a terminal (the editor,
//! the sync thread, notifications).

use super::{
    keys::{self, Action, Keymap},
    theme::Theme,
};
use crate::{
    app::App,
    editor::{self, MissingDir, Note},
    syncer,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use jiff::civil::Date;
use snip_core::{
    cal,
    error::Kind,
    export::{self, Export},
    model::{clean_tag, Entry, Interval, Mode as TimerMode, Period, Phase, TargetKind},
    notes, ops, parse, pomodoro,
    stats::{self, Data, EntrySummary, GoalProgress, Range, Scope, Session, Stats},
    status::{self, Status},
    sync::Outcome,
    timer::{self, TimerState},
    Ctx, Error, Result, Store,
};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Home,
    History,
    Stats,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputKind {
    AddEntry,
    Rename(String),
    Tags(String),
    Goal(String),
    Filter,
    Command,
    AddInterval,
    StaleAt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    pub kind: InputKind,
    pub label: String,
    pub text: String,
}

/// The interval editor: one field at a time, `tab` moves on.
#[derive(Clone, Debug)]
pub struct EditForm {
    pub id: String,
    /// Entry, start and end as typed, and as they were when the form opened.
    pub fields: [String; 3],
    pub was: [String; 3],
    pub active: usize,
    /// A running interval has no end to edit.
    pub running: bool,
    pub capped: bool,
}

/// What the form would save, once it has passed the rules.
pub struct FormCheck {
    pub start: i64,
    pub end: Option<i64>,
    new_start: Option<i64>,
    new_end: Option<i64>,
    new_entry: Option<String>,
}

/// A goal in force, for the Stats view.
#[derive(Clone, Debug)]
pub struct GoalRow {
    pub label: String,
    pub progress: GoalProgress,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirm {
    DeleteEntry(String),
    DeleteInterval(String),
}

#[derive(Clone, Debug)]
pub struct NoteList {
    pub entry: Entry,
    pub items: Vec<(Date, PathBuf)>,
    pub selected: usize,
}

#[derive(Clone, Debug)]
pub enum Mode {
    Normal,
    /// After `g`.
    Goto,
    /// After `space`: the menu popup.
    Leader,
    Help,
    Input(Input),
    Confirm(String, Confirm),
    EditInterval(EditForm),
    /// A forgotten timer was found on open.
    Stale,
    Notes(NoteList),
    /// The entry's linked notes directory does not exist.
    NotesDir(Entry, Date),
}

#[derive(Clone, Debug)]
pub enum HistRow {
    Interval { interval: Interval, conflict: bool },
    Session(Session),
}

const LOCAL: &str = "%Y-%m-%dT%H:%M";
/// How the interval editor shows a time; `parse::time` reads it back.
pub(super) const FIELD: &str = "%Y-%m-%d %H:%M";

pub struct Tui {
    pub(super) store: Store,
    pub(super) ctx: Ctx,
    pub(super) keys: Keymap,
    pub(super) theme: Theme,
    pub(super) view: View,
    pub(super) zen: bool,
    pub(super) mode: Mode,
    pub(super) data: Data,
    pub(super) summaries: Vec<EntrySummary>,
    pub(super) status: Status,
    /// Indexes into `summaries`: the entries the Home list shows.
    pub(super) home: Vec<usize>,
    pub(super) home_selected: usize,
    pub(super) show_archived: bool,
    pub(super) filter: String,
    pub(super) history: Vec<HistRow>,
    pub(super) history_selected: usize,
    pub(super) history_sessions: bool,
    pub(super) scopes: Vec<(Scope, String)>,
    pub(super) scope_selected: usize,
    pub(super) range: Range,
    /// The day the heatmap cursor is on.
    pub(super) cursor: Date,
    /// 53 weeks for the heatmap, and the chosen range for the numbers.
    pub(super) year: Option<Stats>,
    pub(super) ranged: Option<Stats>,
    pub(super) day_sessions: Vec<Session>,
    pub(super) goals: Vec<GoalRow>,
    pub(super) data_dir: PathBuf,
    pub(super) message: Option<(String, bool)>,
    pub(super) sync_label: Option<String>,
    pub(super) syncing: bool,
    pub(super) sync_configured: bool,
    undo: Vec<Export>,
    data_version: i64,
    notified: Option<(Phase, u32)>,
    pub quit: bool,
    /// Set by a key, carried out by the event loop.
    pub want_sync: bool,
    pub pending_edit: Option<Note>,
    pub pending_notify: Option<String>,
}

impl Tui {
    pub fn new(app: &App) -> Result<Tui> {
        let store = app.store()?;
        let ctx = app.ctx();
        let (keys, unknown_keys) = Keymap::new(&app.cfg.keys);
        let (theme, unknown_colours) = Theme::new(&app.cfg.theme);
        let data = Data::load(&store)?;
        let status = status::status(&store, &ctx)?;
        let mut tui = Tui {
            cursor: ctx.cal().date_of(ctx.now),
            summaries: Vec::new(),
            data,
            status,
            data_version: store.data_version()?,
            store,
            ctx,
            keys,
            theme,
            view: View::Home,
            zen: false,
            mode: Mode::Normal,
            home: Vec::new(),
            home_selected: 0,
            show_archived: false,
            filter: String::new(),
            history: Vec::new(),
            history_selected: 0,
            history_sessions: false,
            scopes: vec![(Scope::All, "all".into())],
            scope_selected: 0,
            range: Range::D30,
            year: None,
            ranged: None,
            day_sessions: Vec::new(),
            goals: Vec::new(),
            data_dir: app.data_dir.clone(),
            message: None,
            sync_label: None,
            syncing: false,
            sync_configured: syncer::configured(app),
            undo: Vec::new(),
            notified: None,
            quit: false,
            want_sync: false,
            pending_edit: None,
            pending_notify: None,
        };
        tui.reload(app);
        if let Some(at) = &tui.status.last_sync_at {
            tui.sync_label = Some(format!("synced {}", &at[11..16]));
        }
        if !unknown_keys.is_empty() {
            tui.error(format!("config [keys]: unknown action {}", unknown_keys.join(", ")));
        } else if !unknown_colours.is_empty() {
            tui.error(format!(
                "config [theme]: unknown {} (roles: {})",
                unknown_colours.join(", "),
                super::theme::ROLES.join(", ")
            ));
        }
        // Start on the running entry, and ask about a forgotten timer.
        if let Some(current) = &tui.status.entry {
            if let Some(row) = tui.home.iter().position(|&i| tui.summaries[i].id == current.id) {
                tui.home_selected = row;
            }
        }
        if tui.status.stale {
            tui.mode = Mode::Stale;
        }
        Ok(tui)
    }

    // Loading.

    /// Reads everything again. Cheap enough to do after every change.
    pub fn reload(&mut self, app: &App) {
        self.ctx = app.ctx();
        let loaded = Data::load(&self.store).and_then(|data| {
            let status = status::status(&self.store, &self.ctx)?;
            Ok((data, status))
        });
        match loaded {
            Ok((data, status)) => {
                self.summaries = stats::summaries(&data, &self.ctx);
                self.data = data;
                self.status = status;
            }
            Err(e) => self.error(e.message),
        }
        self.data_version = self.store.data_version().unwrap_or(self.data_version);
        self.refresh();
        self.check_due();
    }

    /// Once a second: picks up changes made elsewhere (a `snip start` in
    /// another terminal) and moves the clocks. Returns whether to redraw.
    pub fn tick(&mut self, app: &App) -> bool {
        let version = self.store.data_version().unwrap_or(self.data_version);
        let clock_visible = self.status.state == TimerState::Running || self.status.pomodoro.is_some();
        if version != self.data_version || clock_visible {
            self.reload(app);
            return true;
        }
        false
    }

    fn matches(&self, name: &str, tags: &[String]) -> bool {
        let needle = self.filter.trim().to_lowercase();
        match needle.strip_prefix('#') {
            Some(tag) => tags.iter().any(|t| t.starts_with(tag)),
            None => needle.is_empty() || name.to_lowercase().contains(&needle),
        }
    }

    /// Rebuilds what the views show from the loaded data.
    pub(super) fn refresh(&mut self) {
        let now = self.ctx.now;
        let selected_id = self.selected().map(|e| e.id.clone());
        self.home = (0..self.summaries.len())
            .filter(|&i| {
                let e = &self.summaries[i];
                (self.show_archived || !e.archived) && self.matches(&e.name, &e.tags)
            })
            .collect();
        // Most recent activity first; what is running is always on top.
        let summaries = &self.summaries;
        self.home.sort_by(|&a, &b| {
            let (a, b) = (&summaries[a], &summaries[b]);
            b.last_active.cmp(&a.last_active).then_with(|| a.name.cmp(&b.name))
        });
        if let Some(row) = selected_id.and_then(|id| self.home.iter().position(|&i| self.summaries[i].id == id)) {
            self.home_selected = row;
        }
        self.home_selected = self.home_selected.min(self.home.len().saturating_sub(1));

        let conflicts = stats::conflicts(&self.data.intervals, now);
        let wanted: Vec<Interval> = self
            .data
            .intervals
            .iter()
            .filter(|i| self.data.entry(&i.entry_id).is_some_and(|e| self.matches(&e.name, &e.tags)))
            .cloned()
            .collect();
        self.history = if self.history_sessions {
            let mut sessions = stats::sessions(&wanted, self.ctx.cfg.session_gap_ms(), now);
            sessions.reverse();
            sessions.into_iter().map(HistRow::Session).collect()
        } else {
            wanted
                .into_iter()
                .rev()
                .map(|interval| HistRow::Interval { conflict: conflicts.contains(&interval.id), interval })
                .collect()
        };
        self.history_selected = self.history_selected.min(self.history.len().saturating_sub(1));

        let scope = self.scopes.get(self.scope_selected).map(|s| s.0.clone()).unwrap_or(Scope::All);
        let mut tags: Vec<&String> = self.data.entries.iter().flat_map(|e| &e.tags).collect();
        tags.sort();
        tags.dedup();
        self.scopes = vec![(Scope::All, "all".to_string())];
        self.scopes.extend(tags.into_iter().map(|t| (Scope::Tag(t.clone()), format!("#{t}"))));
        self.scopes.extend(
            self.data.entries.iter().filter(|e| !e.archived).map(|e| (Scope::Entry(e.id.clone()), e.name.clone())),
        );
        self.scope_selected = self.scopes.iter().position(|s| s.0 == scope).unwrap_or(0);

        if self.view == View::Stats {
            let cal = self.ctx.cal();
            let today = cal.date_of(now);
            let scope = &self.scopes[self.scope_selected].0;
            let year = stats::compute(&self.data, &self.ctx, scope, Range::Y1);
            self.ranged = Some(stats::compute(&self.data, &self.ctx, scope, self.range));
            let first = year.days.first().map_or(today, |d| d.day);
            self.cursor = self.cursor.clamp(self.grid_start().max(first), today);
            self.year = Some(year);
            let (from, to) = (cal.start_of(self.cursor), cal.end_of(self.cursor));
            let of_day: Vec<Interval> =
                stats::scoped(&self.data, scope).filter(|i| i.end_or(now) > from && i.start < to).cloned().collect();
            self.day_sessions = stats::sessions(&of_day, self.ctx.cfg.session_gap_ms(), now);
            let scope = scope.clone();
            self.goals = self.goal_rows(&scope);
        }
    }

    /// The first day of the heatmap: the start of the week 52 weeks back.
    pub(super) fn grid_start(&self) -> Date {
        let cal = self.ctx.cal();
        cal::add_days(cal.week_of(cal.date_of(self.ctx.now)), -52 * 7)
    }

    fn check_due(&mut self) {
        let Some(p) = &self.status.pomodoro else { return };
        if !p.due || self.notified == Some((p.phase, p.completed)) {
            return;
        }
        self.notified = Some((p.phase, p.completed));
        if self.ctx.cfg.pomodoro.notify {
            self.pending_notify = Some(match p.phase {
                Phase::Work => "Pomodoro done: time for a break".to_string(),
                Phase::Break => "Break over: back to work".to_string(),
            });
        }
    }

    pub(super) fn selected(&self) -> Option<&EntrySummary> {
        self.home.get(self.home_selected).and_then(|&i| self.summaries.get(i))
    }

    /// The goals in force that a scope covers, with their progress.
    fn goal_rows(&self, scope: &Scope) -> Vec<GoalRow> {
        let cal = self.ctx.cal();
        let mut rows = Vec::new();
        for goal in self.data.goals.iter().filter(|g| g.effective_to.is_none()) {
            let (own, label) = match goal.target_kind {
                TargetKind::Entry => match self.data.entry(&goal.target) {
                    Some(entry) => (Scope::Entry(goal.target.clone()), entry.name.clone()),
                    None => continue,
                },
                TargetKind::Tag => (Scope::Tag(goal.target.clone()), format!("#{}", goal.target)),
            };
            if *scope != Scope::All && *scope != own {
                continue;
            }
            let days = stats::day_map(&cal, stats::scoped(&self.data, &own), self.ctx.now);
            let progress =
                stats::goal_progress(&cal, self.ctx.now, &self.data.goals, goal.target_kind, &goal.target, &days, true);
            if let Some(progress) = progress {
                let per = if goal.period == Period::Week { "week" } else { "day" };
                rows.push(GoalRow { label: format!("{label} · {}/{per}", minutes_text(goal.minutes)), progress });
            }
        }
        rows
    }

    fn selected_entry(&self) -> Option<Entry> {
        let id = &self.selected()?.id;
        self.data.entry(id).cloned()
    }

    fn current_entry(&self) -> Option<Entry> {
        let id = &self.status.entry.as_ref()?.id;
        self.data.entry(id).cloned()
    }

    fn info(&mut self, message: impl Into<String>) {
        self.message = Some((message.into(), false));
    }

    fn error(&mut self, message: impl Into<String>) {
        self.message = Some((message.into(), true));
    }

    fn report(&mut self, e: Error) {
        self.message = Some((e.message, e.kind != Kind::Nothing));
    }

    /// Runs one change through snip-core, remembering the state before it so
    /// `u` can bring it back.
    fn mutate(&mut self, app: &App, change: impl FnOnce(&Store, &Ctx) -> Result<String>) -> bool {
        let ctx = app.ctx();
        let before = export::export(&self.store, &ctx);
        let done = match change(&self.store, &ctx) {
            Ok(message) => {
                if let Ok(before) = before {
                    self.undo.push(before);
                    if self.undo.len() > 100 {
                        self.undo.remove(0);
                    }
                }
                self.info(message);
                true
            }
            Err(e) => {
                self.report(e);
                false
            }
        };
        self.reload(app);
        done
    }

    fn undo(&mut self, app: &App) {
        match self.undo.pop() {
            Some(before) => {
                match export::restore(&self.store, app.now(), &before) {
                    Ok(_) => self.info("undone"),
                    Err(e) => self.report(e),
                }
                self.reload(app);
            }
            None => self.info("nothing to undo"),
        }
    }

    /// The event loop reports a finished background sync here.
    pub fn sync_done(&mut self, app: &App, result: Result<Outcome>) {
        self.syncing = false;
        match result {
            Ok(_) => self.sync_label = Some(format!("synced {}", parse::local(app.now(), &app.tz, "%H:%M"))),
            Err(e) if e.message.starts_with("offline") => self.sync_label = Some("offline".into()),
            Err(e) => {
                self.sync_label = Some("sync failed".into());
                self.error(e.message);
            }
        }
        self.reload(app);
    }

    /// The event loop reports here when the editor has exited.
    pub fn edit_done(&mut self, app: &App, result: Result<bool>) {
        match result {
            Ok(true) => self.info("note saved"),
            Ok(false) => self.info("empty note discarded"),
            Err(e) => self.report(e),
        }
        if let Mode::Notes(list) = &mut self.mode {
            let dir = notes::dir_for(&list.entry, &app.cfg, &app.data_dir);
            list.items = notes::list(&dir.dir, &app.cfg);
            list.selected = list.selected.min(list.items.len().saturating_sub(1));
        }
        self.reload(app);
    }

    /// The line printed to the terminal when quitting with a timer running.
    pub fn farewell(&self) -> Option<String> {
        let entry = self.status.entry.as_ref()?;
        (self.status.state == TimerState::Running)
            .then(|| format!("running: {} {}", entry.name, parse::clock(self.status.session_seconds)))
    }

    // Keys.

    pub fn handle_key(&mut self, app: &App, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => {
                self.message = None;
                if let Some(name) = keys::name(&key) {
                    if self.zen {
                        self.zen_key(app, &name);
                    } else if let (View::Stats, Some(range)) = (self.view, range_key(&name)) {
                        self.range = range;
                        self.refresh();
                    } else if let Some(action) = self.keys.action(&name) {
                        self.act(app, action);
                    }
                }
            }
            Mode::Goto => self.goto(key),
            Mode::Leader => self.leader(app, key),
            Mode::Help => {}
            Mode::Input(input) => self.input_key(app, input, key),
            Mode::Confirm(question, confirm) => match key.code {
                KeyCode::Char('y') | KeyCode::Enter => self.confirmed(app, confirm),
                KeyCode::Char('n') | KeyCode::Esc | KeyCode::Char('q') => self.info("cancelled"),
                _ => self.mode = Mode::Confirm(question, confirm),
            },
            Mode::EditInterval(form) => self.form_key(app, form, key),
            Mode::Stale => self.stale_key(app, key),
            Mode::Notes(list) => self.notes_key(app, list, key),
            Mode::NotesDir(entry, date) => match key.code {
                KeyCode::Char('c') => self.open_note(app, &entry, date, MissingDir::Create),
                KeyCode::Char('d') => self.open_note(app, &entry, date, MissingDir::UseDefault),
                KeyCode::Esc | KeyCode::Char('q') => {}
                _ => self.mode = Mode::NotesDir(entry, date),
            },
        }
    }

    /// Zen: only pause, break, note and leave do anything.
    fn zen_key(&mut self, app: &App, name: &str) {
        match self.keys.action(name) {
            Some(Action::Pause) => self.toggle(app),
            Some(Action::Break) => self.take_break(app),
            Some(Action::Note) => self.note_for_current(app),
            Some(Action::Zen | Action::Back) => self.zen = false,
            _ => {}
        }
    }

    fn act(&mut self, app: &App, action: Action) {
        match (action, self.view) {
            (Action::Down, View::Home) => {
                self.home_selected = (self.home_selected + 1).min(self.home.len().saturating_sub(1))
            }
            (Action::Up, View::Home) => self.home_selected = self.home_selected.saturating_sub(1),
            (Action::Down, View::History) => {
                self.history_selected = (self.history_selected + 1).min(self.history.len().saturating_sub(1))
            }
            (Action::Up, View::History) => self.history_selected = self.history_selected.saturating_sub(1),
            (Action::Down, View::Stats) => self.move_cursor(1),
            (Action::Up, View::Stats) => self.move_cursor(-1),
            (Action::Left, View::Stats) => self.move_cursor(-7),
            (Action::Right, View::Stats) => self.move_cursor(7),
            (Action::Left | Action::Right, _) => {}
            (Action::Goto, _) => self.mode = Mode::Goto,
            (Action::Leader, _) => self.mode = Mode::Leader,
            (Action::Command, _) => self.ask(InputKind::Command, ":", ""),
            (Action::Filter, View::Home | View::History) => {
                let text = self.filter.clone();
                self.ask(InputKind::Filter, "/", &text);
            }
            (Action::Scope, View::Stats) => {
                self.scope_selected = (self.scope_selected + 1) % self.scopes.len().max(1);
                self.refresh();
            }
            (Action::Sessions, View::History) => {
                self.history_sessions = !self.history_sessions;
                self.history_selected = 0;
                self.refresh();
            }
            (Action::Pause, _) => self.toggle(app),
            (Action::Break, _) => self.take_break(app),
            (Action::Stop, _) => {
                self.mutate(app, |s, ctx| timer::stop(s, ctx, None).map(|()| "stopped".to_string()));
            }
            (Action::Undo, _) => self.undo(app),
            (Action::Zen, _) => {
                if self.status.state == TimerState::Idle {
                    self.info("zen needs a timer: start an entry first");
                } else {
                    self.zen = true;
                }
            }
            (Action::Back, _) => {
                if !self.filter.is_empty() {
                    self.filter.clear();
                    self.refresh();
                }
            }
            (Action::Quit, _) => self.quit = true,

            (Action::Start, View::Home) => {
                if let Some(entry) = self.selected_entry() {
                    self.mutate(app, |s, ctx| {
                        let started = timer::start(s, ctx, &entry, None)?;
                        Ok(if started {
                            format!("started: {}", entry.name)
                        } else {
                            format!("already running: {}", entry.name)
                        })
                    });
                }
            }
            (Action::Void, _) => {
                self.mutate(app, |s, ctx| {
                    let void = ops::void_entry(s, ctx)?;
                    let started = timer::start(s, ctx, &void, None)?;
                    Ok(if started { "started: void".to_string() } else { "already running: void".to_string() })
                });
            }
            (Action::Add, View::Home) => self.ask(InputKind::AddEntry, "new entry (name #tag ...): ", ""),
            (Action::Add, View::History) => {
                let slug = self.selected().map(|e| format!("{}, ", e.slug)).unwrap_or_default();
                self.ask(InputKind::AddInterval, "add interval (entry, start, end or length): ", &slug);
            }
            (Action::Rename, View::Home) => {
                if let Some(e) = self.selected_entry() {
                    self.ask(InputKind::Rename(e.id), "rename: ", &e.name);
                }
            }
            (Action::Tags, View::Home) => {
                if let Some(e) = self.selected_entry() {
                    self.ask(InputKind::Tags(e.id), "tags: ", &e.tags.join(" "));
                }
            }
            (Action::Goal, View::Home) => {
                if let Some(e) = self.selected_entry() {
                    let current =
                        ops::current_goal(&self.data.goals, TargetKind::Entry, &e.id).map_or(String::new(), |g| {
                            let length = minutes_text(g.minutes);
                            if g.period == Period::Week {
                                format!("{length} weekly")
                            } else {
                                length
                            }
                        });
                    self.ask(InputKind::Goal(e.id), "goal (1h, 5h weekly, empty clears): ", &current);
                }
            }
            (Action::Archive, View::Home) => {
                if let Some(e) = self.selected_entry() {
                    self.mutate(app, |s, ctx| {
                        let e = ops::set_archived(s, ctx, &e.id, !e.archived)?;
                        Ok(format!("{}: {}", if e.archived { "archived" } else { "unarchived" }, e.name))
                    });
                }
            }
            (Action::Delete, View::Home) => {
                if let Some(e) = self.selected() {
                    let count = self.data.intervals.iter().filter(|i| i.entry_id == e.id).count();
                    let question = format!("Delete {:?} and its {count} intervals?", e.name);
                    self.mode = Mode::Confirm(question, Confirm::DeleteEntry(e.id.clone()));
                }
            }
            (Action::Delete, View::History) => match self.history.get(self.history_selected) {
                Some(HistRow::Interval { interval, .. }) => {
                    let question = format!("Delete this interval ({})?", self.interval_text(interval));
                    self.mode = Mode::Confirm(question, Confirm::DeleteInterval(interval.id.clone()));
                }
                Some(HistRow::Session(_)) => self.info("switch to intervals to delete one"),
                None => {}
            },
            (Action::Edit, View::History) => match self.history.get(self.history_selected) {
                Some(HistRow::Interval { interval, .. }) => {
                    let tz = &self.ctx.tz;
                    let name = self.data.entry(&interval.entry_id).map_or(String::new(), |e| e.name.clone());
                    let end = interval.end.map_or("now".to_string(), |end| parse::local(end, tz, FIELD));
                    let fields = [name, parse::local(interval.start, tz, FIELD), end];
                    self.mode = Mode::EditInterval(EditForm {
                        id: interval.id.clone(),
                        was: fields.clone(),
                        fields,
                        active: if interval.end.is_some() { 2 } else { 1 },
                        running: interval.end.is_none(),
                        capped: interval.origin == snip_core::model::Origin::Capped,
                    });
                }
                Some(HistRow::Session(_)) => self.info("switch to intervals to edit one"),
                None => {}
            },
            (Action::Start, View::Stats) => self.open_day(),
            (Action::Note, View::Home) => match self.selected_entry() {
                Some(entry) => {
                    let date = self.ctx.cal().date_of(self.ctx.now);
                    self.open_note(app, &entry, date, MissingDir::Fail);
                }
                None => self.info("no entry selected"),
            },
            (Action::Note, _) => self.note_for_current(app),
            (Action::Notes, _) => {
                let entry = if self.view == View::Home { self.selected_entry() } else { self.current_entry() };
                match entry {
                    Some(entry) => {
                        let dir = notes::dir_for(&entry, &app.cfg, &app.data_dir);
                        let items = notes::list(&dir.dir, &app.cfg);
                        if items.is_empty() {
                            self.info(format!("no notes for {} yet", entry.name));
                        } else {
                            self.mode = Mode::Notes(NoteList { entry, items, selected: 0 });
                        }
                    }
                    None => self.info("no entry selected"),
                }
            }
            _ => {}
        }
    }

    fn move_cursor(&mut self, days: i64) {
        let today = self.ctx.cal().date_of(self.ctx.now);
        self.cursor = cal::add_days(self.cursor, days).clamp(self.grid_start(), today);
        self.refresh();
    }

    fn ask(&mut self, kind: InputKind, label: &str, text: &str) {
        self.mode = Mode::Input(Input { kind, label: label.to_string(), text: text.to_string() });
    }

    fn toggle(&mut self, app: &App) {
        self.mutate(app, |s, ctx| {
            Ok(match timer::toggle(s, ctx)? {
                TimerState::Running => "resumed".to_string(),
                _ => "paused".to_string(),
            })
        });
    }

    fn take_break(&mut self, app: &App) {
        self.mutate(app, |s, ctx| {
            Ok(match pomodoro::confirm(s, ctx)? {
                Phase::Break => "break started, timer paused".to_string(),
                Phase::Work => "back to work".to_string(),
            })
        });
    }

    fn note_for_current(&mut self, app: &App) {
        match self.current_entry() {
            Some(entry) => {
                let date = self.ctx.cal().date_of(self.ctx.now);
                self.open_note(app, &entry, date, MissingDir::Fail);
            }
            None => self.info("nothing is running; pick an entry on Home"),
        }
    }

    /// Gets the note file ready and hands it to the event loop, which owns
    /// the terminal the editor needs.
    fn open_note(&mut self, app: &App, entry: &Entry, date: Date, missing: MissingDir) {
        match editor::prepare(app, entry, date, missing) {
            Ok(note) => self.pending_edit = Some(note),
            Err(e) if e.code == "notes_dir_missing" => self.mode = Mode::NotesDir(entry.clone(), date),
            Err(e) => self.report(e),
        }
    }

    fn goto(&mut self, key: KeyEvent) {
        let view = match key.code {
            KeyCode::Char('t') => Some(View::Home),
            KeyCode::Char('h') => Some(View::History),
            KeyCode::Char('s') => Some(View::Stats),
            _ => None,
        };
        if let Some(view) = view {
            self.view = view;
            self.refresh();
            return;
        }
        let end = matches!(key.code, KeyCode::Char('e'));
        if end || matches!(key.code, KeyCode::Char('g')) {
            match self.view {
                View::Home => self.home_selected = if end { self.home.len().saturating_sub(1) } else { 0 },
                View::History => self.history_selected = if end { self.history.len().saturating_sub(1) } else { 0 },
                View::Stats => {
                    self.cursor = if end { self.ctx.cal().date_of(self.ctx.now) } else { self.grid_start() };
                    self.refresh();
                }
            }
        }
    }

    fn leader(&mut self, app: &App, key: KeyEvent) {
        match key.code {
            KeyCode::Char('s') => self.request_sync(),
            KeyCode::Char('p') => {
                let on = self.store.state().map(|s| s.mode == TimerMode::Pomodoro).unwrap_or(false);
                self.mutate(app, |s, ctx| {
                    if on {
                        pomodoro::disable(s, ctx).map(|()| "pomodoro off".to_string())
                    } else {
                        pomodoro::enable(s, ctx).map(|()| "pomodoro on".to_string())
                    }
                });
            }
            KeyCode::Char('a') => {
                self.show_archived = !self.show_archived;
                self.refresh();
                self.info(if self.show_archived { "showing archived entries" } else { "hiding archived entries" });
            }
            KeyCode::Char('?') => self.mode = Mode::Help,
            _ => {}
        }
    }

    fn request_sync(&mut self) {
        if !self.sync_configured {
            self.info("no server is configured; add a [server] section to the config");
        } else if !self.syncing {
            self.want_sync = true;
        }
    }

    fn stale_key(&mut self, app: &App, key: KeyEvent) {
        match key.code {
            KeyCode::Char('k') | KeyCode::Esc | KeyCode::Enter => self.info("timer kept running"),
            KeyCode::Char('s') => {
                self.mutate(app, |s, ctx| timer::stop(s, ctx, Some(ctx.now)).map(|()| "stopped now".to_string()));
            }
            KeyCode::Char('t') => {
                if let Ok(Some(open)) = self.store.open_interval() {
                    let at = (open.start + self.ctx.cfg.stale_after_ms()).min(self.ctx.now);
                    let text = parse::local(at, &self.ctx.tz, LOCAL);
                    self.ask(InputKind::StaleAt, "stop at: ", &text);
                }
            }
            KeyCode::Char('q') => self.quit = true,
            _ => self.mode = Mode::Stale,
        }
    }

    fn notes_key(&mut self, app: &App, mut list: NoteList, key: KeyEvent) {
        let name = keys::name(&key).unwrap_or_default();
        match self.keys.action(&name) {
            Some(Action::Down) => list.selected = (list.selected + 1).min(list.items.len().saturating_sub(1)),
            Some(Action::Up) => list.selected = list.selected.saturating_sub(1),
            Some(Action::Start) => {
                if let Some((date, _)) = list.items.get(list.selected) {
                    let (entry, date) = (list.entry.clone(), *date);
                    self.mode = Mode::Notes(list);
                    self.open_note(app, &entry, date, MissingDir::Fail);
                    return;
                }
            }
            Some(Action::Back | Action::Quit | Action::Notes) => return,
            _ => {}
        }
        self.mode = Mode::Notes(list);
    }

    fn confirmed(&mut self, app: &App, confirm: Confirm) {
        match confirm {
            Confirm::DeleteEntry(id) => {
                self.mutate(app, |s, ctx| ops::delete_entry(s, ctx, &id).map(|e| format!("deleted: {}", e.name)));
            }
            Confirm::DeleteInterval(id) => {
                self.mutate(app, |s, ctx| ops::delete_interval(s, ctx, &id).map(|_| "interval deleted".to_string()));
            }
        }
    }

    // Text fields: a simple insert mode. Esc cancels, enter commits.

    fn input_key(&mut self, app: &App, mut input: Input, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                if input.kind == InputKind::Filter {
                    self.filter.clear();
                    self.refresh();
                }
                return;
            }
            KeyCode::Enter => return self.commit(app, input),
            KeyCode::Backspace => {
                input.text.pop();
            }
            KeyCode::Char('u') if control => input.text.clear(),
            KeyCode::Char('w') if control => {
                let kept = input.text.trim_end().rfind(char::is_whitespace).map_or(0, |i| i + 1);
                input.text.truncate(kept);
            }
            KeyCode::Char(c) if !control => input.text.push(c),
            _ => {}
        }
        if input.kind == InputKind::Filter {
            self.filter = input.text.clone();
            self.refresh();
        }
        self.mode = Mode::Input(input);
    }

    fn commit(&mut self, app: &App, input: Input) {
        let text = input.text.trim().to_string();
        match input.kind {
            InputKind::Filter => {
                self.filter = text;
                self.refresh();
            }
            InputKind::Command => self.command(app, &text),
            InputKind::AddEntry => {
                let (tags, words): (Vec<&str>, Vec<&str>) = text.split_whitespace().partition(|w| w.starts_with('#'));
                let tags: Vec<String> = tags.iter().map(|t| t.to_string()).collect();
                let name = words.join(" ");
                let mut added = None;
                self.mutate(app, |s, ctx| {
                    let entry = ops::add_entry(s, ctx, &name, &tags, None)?;
                    added = Some(entry.id.clone());
                    Ok(format!("added: {}", entry.name))
                });
                if let Some(row) = added.and_then(|id| self.home.iter().position(|&i| self.summaries[i].id == id)) {
                    self.home_selected = row;
                }
            }
            InputKind::Rename(id) => {
                self.mutate(app, |s, ctx| {
                    let edit =
                        ops::EntryEdit { name: Some(text), add_tags: vec![], remove_tags: vec![], notes_dir: None };
                    ops::edit_entry(s, ctx, &id, edit).map(|e| format!("renamed: {}", e.name))
                });
            }
            InputKind::Tags(id) => {
                let tags: Vec<String> = text.split([' ', ',']).map(clean_tag).filter(|t| !t.is_empty()).collect();
                self.mutate(app, |s, ctx| {
                    ops::set_tags(s, ctx, &id, &tags).map(|e| format!("tags: {}", tag_text(&e.tags)))
                });
            }
            InputKind::Goal(id) => {
                self.mutate(app, |s, ctx| {
                    if text.is_empty() {
                        return ops::clear_goal(s, ctx, TargetKind::Entry, &id).map(|_| "goal cleared".to_string());
                    }
                    let mut words = text.split_whitespace();
                    let minutes = parse::duration(words.next().unwrap_or(""))? / 60_000;
                    let weekly = words.next().is_some_and(|w| w.starts_with('w'));
                    let period = if weekly { Period::Week } else { Period::Day };
                    ops::set_goal(s, ctx, TargetKind::Entry, &id, period, minutes)?;
                    Ok(format!("goal: {} per {}", minutes_text(minutes), if weekly { "week" } else { "day" }))
                });
            }
            InputKind::AddInterval => {
                self.mutate(app, |s, ctx| {
                    let parts: Vec<&str> = text.split(',').map(str::trim).collect();
                    let [entry, start, end] = parts[..] else {
                        return Err(Error::user("invalid_interval", "expected: entry, start, end or length"));
                    };
                    let entry = ops::resolve(s, entry, true)?;
                    let start = parse::time(start, ctx.now, &ctx.tz)?;
                    let end = match parse::duration(end) {
                        Ok(length) => start + length,
                        Err(_) => parse::time(end, ctx.now, &ctx.tz)?,
                    };
                    ops::add_interval(s, ctx, &entry.id, start, end)?;
                    Ok(format!("interval added on {}", entry.name))
                });
            }
            InputKind::StaleAt => {
                let stopped = self.mutate(app, |s, ctx| {
                    let at = parse::time(&text, ctx.now, &ctx.tz)?;
                    timer::stop(s, ctx, Some(at))?;
                    Ok(format!("stopped at {}", parse::local(at, &ctx.tz, "%H:%M")))
                });
                if !stopped && self.status.stale {
                    self.mode = Mode::Stale;
                }
            }
        }
    }

    fn command(&mut self, app: &App, line: &str) {
        let (name, argument) = line.split_once(' ').map_or((line, ""), |(n, a)| (n, a.trim()));
        match name {
            "" => {}
            "q" | "quit" => self.quit = true,
            "sync" => self.request_sync(),
            "export" if !argument.is_empty() => {
                let path = snip_core::paths::expand(argument);
                let written = export::export(&self.store, &app.ctx())
                    .and_then(|document| Ok(serde_json::to_string_pretty(&document)?))
                    .and_then(|text| Ok(std::fs::write(&path, format!("{text}\n"))?));
                match written {
                    Ok(()) => self.info(format!("exported to {}", path.display())),
                    Err(e) => self.report(e),
                }
            }
            "import" if !argument.is_empty() => {
                let path = snip_core::paths::expand(argument);
                self.mutate(app, |s, ctx| {
                    let text = std::fs::read_to_string(&path)
                        .map_err(|e| Error::user("import", format!("{}: {e}", path.display())))?;
                    let document: Export = serde_json::from_str(&text)
                        .map_err(|e| Error::user("invalid_import", format!("{}: {e}", path.display())))?;
                    export::import_merge(s, ctx, &document).map(|n| format!("imported: {n} records changed"))
                });
            }
            "export" | "import" => self.error(format!(":{name} needs a file")),
            other => self.error(format!("unknown command :{other} (q, sync, export <file>, import <file>)")),
        }
    }

    /// An interval in words, for the delete question.
    fn interval_text(&self, interval: &Interval) -> String {
        let tz = &self.ctx.tz;
        let end = interval.end.map_or("now".to_string(), |end| parse::local(end, tz, "%H:%M"));
        let name = self.data.entry(&interval.entry_id).map_or("?", |e| e.name.as_str());
        format!("{name}, {} to {end}", parse::local(interval.start, tz, "%a %d %b %H:%M"))
    }

    // The interval editor.

    /// Reads the form and runs it past the rules, without saving anything.
    pub(super) fn check_form(&self, form: &EditForm) -> Result<FormCheck> {
        let interval = self
            .store
            .interval(&form.id)?
            .filter(|i| !i.deleted)
            .ok_or_else(|| Error::user("unknown_interval", "that interval no longer exists"))?;
        let (now, tz) = (self.ctx.now, &self.ctx.tz);
        let typed = |i: usize| Some(form.fields[i].trim()).filter(|text| *text != form.was[i]);
        let new_entry = typed(0).map(|name| ops::resolve(&self.store, name, true)).transpose()?.map(|e| e.id);
        let new_start = typed(1).map(|text| parse::time(text, now, tz)).transpose()?;
        let new_end = match typed(2) {
            Some(text) if !form.running => Some(parse::time(text, now, tz)?),
            _ => None,
        };
        let start = new_start.unwrap_or(interval.start);
        let end = new_end.or(interval.end);
        ops::validate(&self.store, &self.ctx, start, end, Some(&form.id))?;
        Ok(FormCheck { start, end, new_start, new_end, new_entry })
    }

    fn form_key(&mut self, app: &App, mut form: EditForm, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let fields: usize = if form.running { 2 } else { 3 };
        match key.code {
            KeyCode::Esc => return,
            KeyCode::Enter => return self.save_form(app, form),
            KeyCode::Tab | KeyCode::Down => form.active = (form.active + 1) % fields,
            KeyCode::BackTab | KeyCode::Up => form.active = (form.active + fields - 1) % fields,
            KeyCode::Backspace => {
                form.fields[form.active].pop();
            }
            KeyCode::Char('u') if control => form.fields[form.active].clear(),
            KeyCode::Char('w') if control => {
                let text = &mut form.fields[form.active];
                let kept = text.trim_end().rfind(char::is_whitespace).map_or(0, |i| i + 1);
                text.truncate(kept);
            }
            KeyCode::Char(c) if !control => form.fields[form.active].push(c),
            _ => {}
        }
        self.mode = Mode::EditInterval(form);
    }

    fn save_form(&mut self, app: &App, form: EditForm) {
        let saved = match self.check_form(&form) {
            Ok(check) if check.new_start.is_none() && check.new_end.is_none() && check.new_entry.is_none() => {
                self.info("nothing changed");
                true
            }
            Ok(check) => self.mutate(app, |s, ctx| {
                ops::edit_interval(s, ctx, &form.id, check.new_start, check.new_end, check.new_entry.as_deref())?;
                Ok("interval updated".to_string())
            }),
            Err(e) => {
                self.report(e);
                false
            }
        };
        // A refused edit stays open, so it can be fixed.
        if !saved {
            self.mode = Mode::EditInterval(form);
        }
    }

    /// Stats: shows the day under the cursor in History.
    fn open_day(&mut self) {
        let cal = self.ctx.cal();
        let day = self.cursor;
        let first = self.data.intervals.iter().rev().find(|i| cal.date_of(i.start) == day).map(|i| i.id.clone());
        let Some(first) = first else {
            return self.info(format!("nothing tracked on {}", day.strftime("%a %d %b")));
        };
        self.filter.clear();
        self.history_sessions = false;
        self.view = View::History;
        self.refresh();
        let row = self
            .history
            .iter()
            .position(|row| matches!(row, HistRow::Interval { interval, .. } if interval.id == first));
        self.history_selected = row.unwrap_or(0);
    }
}

fn range_key(name: &str) -> Option<Range> {
    let index = "12345".find(name).filter(|_| name.len() == 1)?;
    Some(Range::ALL[index])
}

pub(super) fn tag_text(tags: &[String]) -> String {
    tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" ")
}

/// `90` minutes as `1h30m`, in the form the goal field reads back.
pub(super) fn minutes_text(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h{m}m"),
    }
}
