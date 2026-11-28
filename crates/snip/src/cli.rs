//! The command line. Anything the TUI can do, a subcommand can do.

use crate::{
    app::App,
    editor::{self, MissingDir},
    syncer, tui,
};
use clap::{Args, CommandFactory, Parser, Subcommand};
use clap_complete::engine::{ArgValueCompleter, CompletionCandidate};
use serde_json::{json, Value};
use snip_core::{
    export,
    model::{Entry, Interval, Period, TargetKind},
    ops, parse, pomodoro,
    stats::{self, Data, Range, Scope},
    status::{self, Status},
    timer::{self, TimerState},
    Ctx, Error, Result, Store,
};
use std::{
    io::{IsTerminal, Write},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Parser)]
#[command(name = "snip", version, about = "A personal activity timer. Run without arguments for the TUI.")]
struct Cli {
    /// Print JSON instead of text (also `output = "json"` in the config)
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start the timer on an entry, closing whatever was running
    Start {
        #[arg(add = ArgValueCompleter::new(complete_entry))]
        entry: String,
        /// Start in the past: 14:30, "yesterday 22:00", 2026-11-27T22:00, -40m
        #[arg(long, value_name = "TIME", allow_hyphen_values = true)]
        at: Option<String>,
        /// Create the entry if it does not exist
        #[arg(long)]
        create: bool,
        /// Turn pomodoro mode on
        #[arg(long)]
        pomodoro: bool,
    },
    /// Start a bare timer: time on nothing in particular (the built-in `void` entry)
    Void {
        /// Start in the past
        #[arg(long, value_name = "TIME", allow_hyphen_values = true)]
        at: Option<String>,
        /// Turn pomodoro mode on
        #[arg(long)]
        pomodoro: bool,
    },
    /// Pause: stop counting, keep the entry current
    Pause,
    /// Resume the current entry
    Resume,
    /// Pause if running, resume if paused
    Toggle,
    /// Stop the timer and clear the current entry
    Stop {
        /// Stop at a time in the past
        #[arg(long, value_name = "TIME", allow_hyphen_values = true, conflicts_with = "after")]
        at: Option<String>,
        /// Stop this long after the interval started: 1h30m
        #[arg(long, value_name = "DURATION")]
        after: Option<String>,
    },
    /// Current state, elapsed time, today's totals, goal and pomodoro
    Status,
    /// Create, list and change entries
    Entry {
        #[command(subcommand)]
        command: EntryCommand,
    },
    /// List intervals (the last 7 days unless --since is given), or change them
    #[command(args_conflicts_with_subcommands = true)]
    Log {
        #[command(subcommand)]
        command: Option<LogCommand>,
        #[command(flatten)]
        filter: LogFilter,
    },
    /// Totals, streaks, per-day buckets and goal progress
    Stats {
        #[arg(long, add = ArgValueCompleter::new(complete_entry), conflicts_with = "tag")]
        entry: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        /// 7d, 30d, 90d, 1y or all
        #[arg(long, default_value = "30d")]
        range: String,
    },
    /// Time targets per day or week, for an entry or a #tag
    Goal {
        #[command(subcommand)]
        command: GoalCommand,
    },
    /// Open, print or locate the day's note for an entry
    #[command(args_conflicts_with_subcommands = true)]
    Note {
        #[command(subcommand)]
        command: Option<NoteCommand>,
        /// Defaults to the current entry
        #[arg(add = ArgValueCompleter::new(complete_entry))]
        entry: Option<String>,
        /// The day: 2026-11-27, today, yesterday
        #[arg(long)]
        date: Option<String>,
        /// Write the note to stdout instead of opening it
        #[arg(long)]
        print: bool,
        /// Print only the path
        #[arg(long)]
        path: bool,
    },
    /// Pomodoro mode: a phase clock over the same timer
    Pomodoro {
        #[command(subcommand)]
        command: PomodoroCommand,
    },
    /// Sync with the server now
    Sync {
        /// No output, and give way if another sync is running
        #[arg(long)]
        quiet: bool,
    },
    /// Write every live record as one JSON document
    Export {
        /// Write to a file instead of stdout
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Read an export file
    Import {
        #[arg(long)]
        file: PathBuf,
        /// Last write wins per record, as in sync (the default)
        #[arg(long, conflicts_with = "replace")]
        merge: bool,
        /// Make local data equal to the file; everything else is deleted
        #[arg(long)]
        replace: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Locate or print the resolved config
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Print the shell completion script (completes entry names too)
    Completions { shell: String },
}

#[derive(Subcommand)]
enum EntryCommand {
    /// Create an entry
    Add {
        name: String,
        #[arg(long = "tag", value_name = "TAG")]
        tags: Vec<String>,
        /// Keep this entry's notes here, for example ~/repos/book/notes
        #[arg(long, value_name = "PATH")]
        notes_dir: Option<String>,
    },
    /// List entries with their totals
    List {
        #[arg(long)]
        tag: Option<String>,
        /// Include archived entries
        #[arg(long)]
        archived: bool,
    },
    /// Rename, retag or relink an entry
    Edit {
        #[arg(add = ArgValueCompleter::new(complete_entry))]
        entry: String,
        #[arg(long)]
        name: Option<String>,
        /// +tag adds, -tag removes
        #[arg(long = "tag", value_name = "+TAG|-TAG", allow_hyphen_values = true)]
        tags: Vec<String>,
        /// Empty to unlink
        #[arg(long, value_name = "PATH")]
        notes_dir: Option<String>,
    },
    /// Hide an entry from the list and from matching; it stays in stats
    Archive {
        #[arg(add = ArgValueCompleter::new(complete_entry))]
        entry: String,
    },
    Unarchive { entry: String },
    /// Delete an entry and all of its intervals
    Rm {
        #[arg(add = ArgValueCompleter::new(complete_entry))]
        entry: String,
        #[arg(long)]
        yes: bool,
    },
    /// Move all intervals from one entry to another and delete the first
    Merge {
        #[arg(add = ArgValueCompleter::new(complete_entry))]
        from: String,
        #[arg(add = ArgValueCompleter::new(complete_entry))]
        into: String,
    },
}

#[derive(Args)]
struct LogFilter {
    #[arg(long, add = ArgValueCompleter::new(complete_entry))]
    entry: Option<String>,
    #[arg(long)]
    tag: Option<String>,
    #[arg(long, value_name = "TIME", allow_hyphen_values = true)]
    since: Option<String>,
    #[arg(long, value_name = "TIME", allow_hyphen_values = true)]
    until: Option<String>,
    /// Show derived sessions instead of intervals
    #[arg(long)]
    sessions: bool,
}

#[derive(Subcommand)]
enum LogCommand {
    /// Add a manual interval
    Add {
        #[arg(add = ArgValueCompleter::new(complete_entry))]
        entry: String,
        #[arg(long, value_name = "TIME", allow_hyphen_values = true)]
        start: String,
        #[arg(long, value_name = "TIME", allow_hyphen_values = true, required_unless_present = "for_", conflicts_with = "for_")]
        end: Option<String>,
        #[arg(long = "for", value_name = "DURATION")]
        for_: Option<String>,
    },
    /// Fix an interval's start, end or entry
    Edit {
        id: String,
        #[arg(long, value_name = "TIME", allow_hyphen_values = true)]
        start: Option<String>,
        #[arg(long, value_name = "TIME", allow_hyphen_values = true)]
        end: Option<String>,
        #[arg(long, add = ArgValueCompleter::new(complete_entry))]
        entry: Option<String>,
    },
    /// Delete an interval
    Rm { id: String },
}

#[derive(Subcommand)]
enum GoalCommand {
    /// `snip goal set kubernetes 1h`, `snip goal set '#music' 5h --weekly`
    Set {
        #[arg(value_name = "ENTRY|#TAG", add = ArgValueCompleter::new(complete_entry))]
        target: String,
        duration: String,
        #[arg(long)]
        weekly: bool,
    },
    List,
    Rm {
        #[arg(value_name = "ENTRY|#TAG", add = ArgValueCompleter::new(complete_entry))]
        target: String,
    },
}

#[derive(Subcommand)]
enum NoteCommand {
    /// List an entry's notes
    List {
        #[arg(add = ArgValueCompleter::new(complete_entry))]
        entry: Option<String>,
    },
}

#[derive(Subcommand)]
enum PomodoroCommand {
    On,
    Off,
    /// Confirm what is suggested: take the break, or get back to work after one
    Break,
    /// Decline a suggested break and start the next work phase
    Skip,
}

#[derive(Subcommand)]
enum ConfigCommand {
    Path,
    Show,
}

fn complete_entry(current: &std::ffi::OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy().to_lowercase();
    let entries = App::load().and_then(|app| app.store_read_only()).and_then(|store| store.entries());
    entries
        .unwrap_or_default()
        .into_iter()
        .filter(|e| !e.archived && e.slug.starts_with(&prefix))
        .map(|e| CompletionCandidate::new(e.slug).help(Some(e.name.into())))
        .collect()
}

static JSON: AtomicBool = AtomicBool::new(false);

fn json_mode() -> bool {
    JSON.load(Ordering::Relaxed)
}

pub fn run() -> i32 {
    clap_complete::CompleteEnv::with_factory(Cli::command).complete();
    let cli = Cli::parse();
    JSON.store(cli.json, Ordering::Relaxed);
    match dispatch(cli) {
        Ok(()) => 0,
        Err(e) => {
            if json_mode() {
                eprintln!("{}", json!({"error": {"code": e.code, "message": e.message}}));
            } else {
                eprintln!("snip: {}", e.message);
            }
            e.exit_code()
        }
    }
}

/// One JSON object on stdout, or short human text.
fn emit(value: impl serde::Serialize, text: impl FnOnce() -> String) -> Result<()> {
    let out = if json_mode() { serde_json::to_string_pretty(&value)? } else { text() };
    let mut stdout = std::io::stdout().lock();
    // A closed pipe (`snip log | head`) is not an error worth reporting.
    let _ = writeln!(stdout, "{}", out.trim_end());
    Ok(())
}

fn confirm(question: &str, yes: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        return Err(Error::user("confirmation_needed", format!("{question} Pass --yes to confirm.")));
    }
    eprint!("{question} [y/N] ");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if answer.trim().eq_ignore_ascii_case("y") || answer.trim().eq_ignore_ascii_case("yes") {
        Ok(())
    } else {
        Err(Error::nothing("cancelled"))
    }
}

// Text and JSON shapes shared by several commands.

pub fn status_line(st: &Status) -> String {
    let today = format!("today {}", parse::human(st.today_seconds));
    let mut line = match (&st.state, &st.entry) {
        (TimerState::Running, Some(entry)) => {
            format!("running: {} {} ({today})", entry.name, parse::clock(st.session_seconds))
        }
        (TimerState::Paused, Some(entry)) => {
            format!("paused: {} {} ({today})", entry.name, parse::clock(st.session_seconds))
        }
        _ => format!("idle ({today})"),
    };
    if st.stale {
        line.push_str(&format!(" [stale: running for {}]", parse::human(st.interval_seconds)));
    }
    if let Some(goal) = &st.goal {
        let period = if goal.period == Period::Week { "week" } else { "day" };
        line.push_str(&format!(
            "\ngoal: {} of {} this {period}{}",
            parse::human(goal.done_seconds),
            parse::human(goal.target_seconds),
            if goal.met { ", met" } else { "" }
        ));
    }
    if let Some(p) = &st.pomodoro {
        let phase = if p.phase == snip_core::model::Phase::Break { "break" } else { "work" };
        line.push_str(&if p.due {
            let next = if phase == "work" { "break?" } else { "back to work?" };
            format!("\npomodoro: {phase} over by {}, {next} (`snip pomodoro break`)", parse::clock(-p.remaining_seconds))
        } else {
            format!("\npomodoro: {phase}, {} left", parse::clock(p.remaining_seconds))
        });
    }
    if let Some(error) = &st.last_sync_error {
        line.push_str(&format!("\nlast sync failed: {error}"));
    }
    line
}

fn entry_json(entry: &Entry) -> Value {
    json!({
        "id": entry.id,
        "slug": entry.slug,
        "name": entry.name,
        "tags": entry.tags,
        "notes_dir": entry.notes_dir,
        "archived": entry.archived,
    })
}

fn interval_json(s: &Store, ctx: &Ctx, interval: &Interval, conflict: bool) -> Result<Value> {
    let entry = s.entry(&interval.entry_id)?;
    Ok(json!({
        "id": interval.id,
        "entry": entry.as_ref().map(|e| e.slug.clone()),
        "name": entry.as_ref().map(|e| e.name.clone()),
        "start": parse::rfc3339(interval.start, &ctx.tz),
        "end": interval.end.map(|end| parse::rfc3339(end, &ctx.tz)),
        "seconds": interval.millis(ctx.now) / 1000,
        "origin": interval.origin.as_str(),
        "running": interval.end.is_none(),
        "conflict": conflict,
    }))
}

fn interval_line(row: &Value) -> String {
    let clock = |key: &str| row[key].as_str().map(|t| t[11..16].to_string());
    let mut line = format!(
        "{}  {} {} to {}  {:>8}  {}",
        ops::short_id(row["id"].as_str().unwrap_or("")),
        &row["start"].as_str().unwrap_or("")[..10],
        clock("start").unwrap_or_default(),
        clock("end").unwrap_or_else(|| "now  ".into()),
        parse::human(row["seconds"].as_i64().unwrap_or(0)),
        row["name"].as_str().unwrap_or("?"),
    );
    if row["origin"] != "timer" {
        line.push_str(&format!(" [{}]", row["origin"].as_str().unwrap_or("")));
    }
    if row["conflict"] == true {
        line.push_str(" [overlaps]");
    }
    line
}

/// `guitar` is an entry, `#music` is a tag.
fn target(s: &Store, text: &str) -> Result<(TargetKind, String, String)> {
    match text.strip_prefix('#') {
        Some(tag) => {
            let tag = snip_core::model::clean_tag(tag);
            Ok((TargetKind::Tag, tag.clone(), format!("#{tag}")))
        }
        None => {
            let entry = ops::resolve(s, text, true)?;
            Ok((TargetKind::Entry, entry.id, entry.name))
        }
    }
}

fn current_entry(s: &Store) -> Result<Entry> {
    let id = match s.open_interval()? {
        Some(open) => Some(open.entry_id),
        None => s.state()?.current_entry_id,
    };
    match id {
        Some(id) => ops::live_entry(s, &id),
        None => Err(Error::user("no_current_entry", "nothing is running; name an entry")),
    }
}

fn dispatch(cli: Cli) -> Result<()> {
    let Some(command) = cli.command else {
        let app = App::load()?;
        return tui::run(&app);
    };
    if let Command::Completions { shell } = &command {
        return completions(shell);
    }
    let app = App::load()?;
    if app.cfg.output == snip_core::config::Output::Json {
        JSON.store(true, Ordering::Relaxed);
    }
    let ctx = app.ctx();
    let tz = &ctx.tz;
    let time = |text: &str| parse::time(text, ctx.now, tz);

    // Commands that only read never sync and open the database read-only.
    let mutating = match &command {
        Command::Status | Command::Stats { .. } | Command::Export { .. } | Command::Config { .. } => false,
        Command::Sync { .. } => false,
        Command::Entry { command: EntryCommand::List { .. } } => false,
        Command::Goal { command: GoalCommand::List } => false,
        Command::Log { command: None, .. } => false,
        Command::Note { .. } => false,
        _ => true,
    };

    match command {
        Command::Config { command } => {
            return match command {
                ConfigCommand::Path => emit(json!({"v": 1, "path": app.config_file}), || app.config_file.display().to_string()),
                ConfigCommand::Show => emit(json!({"v": 1, "config": app.cfg}), || app.cfg.to_toml()),
            };
        }
        Command::Sync { quiet } => {
            if !quiet {
                if let Some(warning) = syncer::token_warning(&app) {
                    eprintln!("{warning}");
                }
            }
            let outcome = syncer::sync(&app, !quiet)?;
            if quiet {
                return Ok(());
            }
            return emit(json!({"v": 1, "pushed": outcome.pushed, "pulled": outcome.pulled}), || {
                format!("synced: pushed {}, pulled {}", outcome.pushed, outcome.pulled)
            });
        }
        _ => {}
    }

    let s = if mutating { app.store()? } else { app.store_read_only()? };
    let show_status = |lead: Option<String>| -> Result<()> {
        let st = status::status(&s, &app.ctx())?;
        emit(&st, || match &lead {
            Some(lead) => lead.clone(),
            None => status_line(&st),
        })
    };

    match command {
        Command::Config { .. } | Command::Sync { .. } | Command::Completions { .. } => unreachable!(),

        Command::Start { entry, at, create, pomodoro: with_pomodoro } => {
            let at = at.as_deref().map(time).transpose()?;
            let entry = match ops::resolve(&s, &entry, false) {
                Err(e) if create && e.code == "unknown_entry" => ops::add_entry(&s, &ctx, &entry, &[], None)?,
                other => other?,
            };
            let started = timer::start(&s, &ctx, &entry, at)?;
            if with_pomodoro && s.state()?.mode == snip_core::model::Mode::Countup {
                pomodoro::enable(&s, &ctx)?;
            }
            show_status(Some(if started {
                format!("started: {}", entry.name)
            } else {
                format!("already running: {}", entry.name)
            }))?;
        }
        Command::Void { at, pomodoro: with_pomodoro } => {
            let at = at.as_deref().map(time).transpose()?;
            let entry = ops::void_entry(&s, &ctx)?;
            let started = timer::start(&s, &ctx, &entry, at)?;
            if with_pomodoro && s.state()?.mode == snip_core::model::Mode::Countup {
                pomodoro::enable(&s, &ctx)?;
            }
            show_status(Some(if started { "started: void".into() } else { "already running: void".into() }))?;
        }
        Command::Pause => {
            timer::pause(&s, &ctx)?;
            show_status(None)?;
        }
        Command::Resume => {
            timer::resume(&s, &ctx)?;
            show_status(None)?;
        }
        Command::Toggle => {
            timer::toggle(&s, &ctx)?;
            show_status(None)?;
        }
        Command::Stop { at, after } => {
            let at = match (at, after) {
                (Some(at), _) => Some(time(&at)?),
                (None, Some(after)) => Some(timer::after_start(&s, parse::duration(&after)?)?),
                (None, None) => None,
            };
            let before = status::status(&s, &ctx)?;
            timer::stop(&s, &ctx, at)?;
            let name = before.entry.map(|e| e.name).unwrap_or_default();
            show_status(Some(format!("stopped: {name}")))?;
        }
        Command::Status => show_status(None)?,

        Command::Entry { command } => match command {
            EntryCommand::Add { name, tags, notes_dir } => {
                timer::cap_stale(&s, &ctx)?;
                let entry = ops::add_entry(&s, &ctx, &name, &tags, notes_dir)?;
                emit(json!({"v": 1, "entry": entry_json(&entry)}), || format!("added: {} ({})", entry.name, entry.slug))?;
            }
            EntryCommand::List { tag, archived } => {
                let tag = tag.map(|t| snip_core::model::clean_tag(&t));
                let data = Data::load(&s)?;
                let rows: Vec<stats::EntrySummary> = stats::summaries(&data, &ctx)
                    .into_iter()
                    .filter(|e| archived || !e.archived)
                    .filter(|e| tag.as_ref().is_none_or(|t| e.tags.contains(t)))
                    .collect();
                emit(json!({"v": 1, "entries": rows}), || {
                    if rows.is_empty() {
                        return "no entries; add one with `snip entry add <name>`".into();
                    }
                    let width = rows.iter().map(|e| e.slug.chars().count()).max().unwrap_or(0);
                    let mut lines = vec![format!("{:width$}  {:>8}  {:>8}  {:>9}  tags", "entry", "today", "week", "total")];
                    for e in &rows {
                        let tags: Vec<String> = e.tags.iter().map(|t| format!("#{t}")).collect();
                        lines.push(format!(
                            "{:width$}  {:>8}  {:>8}  {:>9}  {}{}",
                            e.slug,
                            parse::human(e.today_seconds),
                            parse::human(e.week_seconds),
                            parse::human(e.total_seconds),
                            tags.join(" "),
                            if e.archived { " (archived)" } else { "" },
                        ));
                    }
                    lines.join("\n")
                })?;
            }
            EntryCommand::Edit { entry, name, tags, notes_dir } => {
                timer::cap_stale(&s, &ctx)?;
                let entry = ops::resolve(&s, &entry, true)?;
                let (remove, add): (Vec<String>, Vec<String>) = tags.into_iter().partition(|t| t.starts_with('-'));
                let edit = ops::EntryEdit {
                    name,
                    add_tags: add.iter().map(|t| t.trim_start_matches('+').to_string()).collect(),
                    remove_tags: remove.iter().map(|t| t.trim_start_matches('-').to_string()).collect(),
                    notes_dir: notes_dir.map(|d| Some(d).filter(|d| !d.is_empty())),
                };
                let entry = ops::edit_entry(&s, &ctx, &entry.id, edit)?;
                emit(json!({"v": 1, "entry": entry_json(&entry)}), || format!("updated: {} ({})", entry.name, entry.slug))?;
            }
            EntryCommand::Archive { entry } => {
                timer::cap_stale(&s, &ctx)?;
                let entry = ops::resolve(&s, &entry, false)?;
                let entry = ops::set_archived(&s, &ctx, &entry.id, true)?;
                emit(json!({"v": 1, "entry": entry_json(&entry)}), || format!("archived: {}", entry.name))?;
            }
            EntryCommand::Unarchive { entry } => {
                timer::cap_stale(&s, &ctx)?;
                let entry = ops::resolve(&s, &entry, true)?;
                let entry = ops::set_archived(&s, &ctx, &entry.id, false)?;
                emit(json!({"v": 1, "entry": entry_json(&entry)}), || format!("unarchived: {}", entry.name))?;
            }
            EntryCommand::Rm { entry, yes } => {
                timer::cap_stale(&s, &ctx)?;
                let entry = ops::resolve(&s, &entry, true)?;
                let count = s.intervals_of(&entry.id)?.len();
                confirm(&format!("Delete {:?} and its {count} intervals?", entry.name), yes)?;
                ops::delete_entry(&s, &ctx, &entry.id)?;
                emit(json!({"v": 1, "deleted": entry_json(&entry), "intervals": count}), || {
                    format!("deleted: {} and {count} intervals", entry.name)
                })?;
            }
            EntryCommand::Merge { from, into } => {
                timer::cap_stale(&s, &ctx)?;
                let from = ops::resolve(&s, &from, true)?;
                let into = ops::resolve(&s, &into, true)?;
                let moved = ops::merge_entries(&s, &ctx, &from.id, &into.id)?;
                let into = ops::live_entry(&s, &into.id)?;
                emit(json!({"v": 1, "entry": entry_json(&into), "moved": moved}), || {
                    format!("merged: {moved} intervals moved from {} to {}", from.name, into.name)
                })?;
            }
        },

        Command::Log { command: None, filter } => {
            let entry = filter.entry.as_deref().map(|e| ops::resolve(&s, e, true)).transpose()?;
            let tag = filter.tag.map(|t| snip_core::model::clean_tag(&t));
            let since = match &filter.since {
                Some(since) => time(since)?,
                None => ctx.now - 7 * 86_400_000,
            };
            let until = filter.until.as_deref().map(time).transpose()?.unwrap_or(i64::MAX);
            let entries = s.entries()?;
            let all = s.intervals()?;
            let conflicts = stats::conflicts(&all, ctx.now);
            let wanted: Vec<Interval> = all
                .into_iter()
                .filter(|i| i.end_or(ctx.now) > since && i.start < until)
                .filter(|i| entry.as_ref().is_none_or(|e| e.id == i.entry_id))
                .filter(|i| {
                    tag.as_ref().is_none_or(|t| entries.iter().any(|e| e.id == i.entry_id && e.tags.contains(t)))
                })
                .collect();
            if filter.sessions {
                let rows: Vec<Value> = stats::sessions(&wanted, ctx.cfg.session_gap_ms(), ctx.now)
                    .iter()
                    .map(|session| {
                        let entry = entries.iter().find(|e| e.id == session.entry_id);
                        json!({
                            "entry": entry.map(|e| e.slug.clone()),
                            "name": entry.map(|e| e.name.clone()),
                            "start": parse::rfc3339(session.start, tz),
                            "end": parse::rfc3339(session.end, tz),
                            "seconds": session.seconds,
                            "intervals": session.intervals,
                            "running": session.running,
                        })
                    })
                    .collect();
                emit(json!({"v": 1, "sessions": rows}), || {
                    let lines: Vec<String> = rows
                        .iter()
                        .map(|row| {
                            format!(
                                "{} {} to {}  {:>8}  {}{}",
                                &row["start"].as_str().unwrap_or("")[..10],
                                &row["start"].as_str().unwrap_or("")[11..16],
                                if row["running"] == true { "now  " } else { &row["end"].as_str().unwrap_or("")[11..16] },
                                parse::human(row["seconds"].as_i64().unwrap_or(0)),
                                row["name"].as_str().unwrap_or("?"),
                                match row["intervals"].as_i64() {
                                    Some(n) if n > 1 => format!(" ({n} intervals)"),
                                    _ => String::new(),
                                },
                            )
                        })
                        .collect();
                    if lines.is_empty() { "no sessions in that range".into() } else { lines.join("\n") }
                })?;
            } else {
                let rows = wanted
                    .iter()
                    .map(|i| interval_json(&s, &ctx, i, conflicts.contains(&i.id)))
                    .collect::<Result<Vec<Value>>>()?;
                emit(json!({"v": 1, "intervals": rows}), || {
                    let lines: Vec<String> = rows.iter().map(interval_line).collect();
                    if lines.is_empty() { "no intervals in that range".into() } else { lines.join("\n") }
                })?;
            }
        }
        Command::Log { command: Some(command), .. } => {
            timer::cap_stale(&s, &ctx)?;
            let (verb, interval) = match command {
                LogCommand::Add { entry, start, end, for_ } => {
                    let entry = ops::resolve(&s, &entry, true)?;
                    let start = time(&start)?;
                    let end = match (end, for_) {
                        (Some(end), _) => time(&end)?,
                        (None, Some(length)) => start + parse::duration(&length)?,
                        (None, None) => unreachable!("clap requires --end or --for"),
                    };
                    ("added", ops::add_interval(&s, &ctx, &entry.id, start, end)?)
                }
                LogCommand::Edit { id, start, end, entry } => {
                    let interval = ops::resolve_interval(&s, &id)?;
                    let entry = entry.as_deref().map(|e| ops::resolve(&s, e, true)).transpose()?;
                    let start = start.as_deref().map(time).transpose()?;
                    let end = end.as_deref().map(time).transpose()?;
                    if start.is_none() && end.is_none() && entry.is_none() {
                        return Err(Error::nothing("nothing to change; pass --start, --end or --entry"));
                    }
                    ("updated", ops::edit_interval(&s, &ctx, &interval.id, start, end, entry.as_ref().map(|e| e.id.as_str()))?)
                }
                LogCommand::Rm { id } => {
                    let interval = ops::resolve_interval(&s, &id)?;
                    ("deleted", ops::delete_interval(&s, &ctx, &interval.id)?)
                }
            };
            let row = interval_json(&s, &ctx, &interval, false)?;
            emit(json!({"v": 1, "interval": row}), || format!("{verb}: {}", interval_line(&row)))?;
        }

        Command::Stats { entry, tag, range } => {
            let range = Range::parse(&range)
                .ok_or_else(|| Error::user("invalid_range", format!("unknown range {range:?} (7d, 30d, 90d, 1y, all)")))?;
            let scope = match (entry, tag) {
                (Some(entry), _) => Scope::Entry(ops::resolve(&s, &entry, true)?.id),
                (None, Some(tag)) => Scope::Tag(snip_core::model::clean_tag(&tag)),
                (None, None) => Scope::All,
            };
            let stats = stats::compute(&Data::load(&s)?, &ctx, &scope, range);
            let mut value = serde_json::to_value(&stats)?;
            if let Value::Object(map) = &mut value {
                map.shift_insert(0, "v".into(), json!(1));
            }
            emit(value, || stats_text(&stats))?;
        }

        Command::Goal { command } => match command {
            GoalCommand::Set { target: text, duration, weekly } => {
                timer::cap_stale(&s, &ctx)?;
                let (kind, id, label) = target(&s, &text)?;
                let minutes = parse::duration(&duration)? / 60_000;
                let period = if weekly { Period::Week } else { Period::Day };
                let goal = ops::set_goal(&s, &ctx, kind, &id, period, minutes)?;
                emit(json!({"v": 1, "goal": goal_json(&s, &goal)?}), || {
                    format!("goal: {label} {} per {}", parse::human(minutes * 60), if weekly { "week" } else { "day" })
                })?;
            }
            GoalCommand::Rm { target: text } => {
                timer::cap_stale(&s, &ctx)?;
                let (kind, id, label) = target(&s, &text)?;
                let goal = ops::clear_goal(&s, &ctx, kind, &id)?;
                emit(json!({"v": 1, "removed": goal_json(&s, &goal)?}), || format!("goal removed: {label}"))?;
            }
            GoalCommand::List => {
                let data = Data::load(&s)?;
                let cal = ctx.cal();
                let mut rows = Vec::new();
                for goal in data.goals.iter().filter(|g| g.effective_to.is_none()) {
                    let scope = match goal.target_kind {
                        TargetKind::Entry => Scope::Entry(goal.target.clone()),
                        TargetKind::Tag => Scope::Tag(goal.target.clone()),
                    };
                    let days = stats::day_map(&cal, stats::scoped(&data, &scope), ctx.now);
                    let progress = stats::goal_progress(&cal, ctx.now, &data.goals, goal.target_kind, &goal.target, &days, true);
                    let mut row = goal_json(&s, goal)?;
                    row["progress"] = serde_json::to_value(&progress)?;
                    rows.push(row);
                }
                emit(json!({"v": 1, "goals": rows}), || {
                    if rows.is_empty() {
                        return "no goals; set one with `snip goal set <entry|#tag> <duration>`".into();
                    }
                    rows.iter()
                        .map(|row| {
                            let p = &row["progress"];
                            format!(
                                "{}  {} of {} this {}{}  streak {}",
                                row["label"].as_str().unwrap_or(""),
                                parse::human(p["done_seconds"].as_i64().unwrap_or(0)),
                                parse::human(p["target_seconds"].as_i64().unwrap_or(0)),
                                row["period"].as_str().unwrap_or("day"),
                                if p["met"] == true { " (met)" } else { "" },
                                p["streak"].as_i64().unwrap_or(0),
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })?;
            }
        },

        Command::Note { command: Some(NoteCommand::List { entry }), .. } => {
            let entry = match entry {
                Some(entry) => ops::resolve(&s, &entry, true)?,
                None => current_entry(&s)?,
            };
            let dir = snip_core::notes::dir_for(&entry, &app.cfg, &app.data_dir);
            let notes = snip_core::notes::list(&dir.dir, &app.cfg);
            let rows: Vec<Value> = notes.iter().map(|(date, path)| json!({"date": date.to_string(), "path": path})).collect();
            emit(json!({"v": 1, "entry": entry.slug, "dir": dir.dir, "notes": rows}), || {
                if notes.is_empty() {
                    return format!("no notes for {} in {}", entry.name, dir.dir.display());
                }
                notes.iter().map(|(date, path)| format!("{date}  {}", path.display())).collect::<Vec<_>>().join("\n")
            })?;
        }
        Command::Note { command: None, entry, date, print, path } => {
            let entry = match entry {
                Some(entry) => ops::resolve(&s, &entry, true)?,
                None => current_entry(&s)?,
            };
            let date = match date {
                Some(date) => parse::date(&date, ctx.now, &ctx.cal())?,
                None => ctx.cal().date_of(ctx.now),
            };
            let (_, file) = editor::locate(&app, &entry, date);
            if path {
                emit(json!({"v": 1, "path": file, "exists": file.exists()}), || file.display().to_string())?;
            } else if print {
                let content = std::fs::read_to_string(&file)
                    .map_err(|_| Error::user("no_note", format!("there is no note at {}", file.display())))?;
                emit(json!({"v": 1, "path": file, "content": content}), || content.clone())?;
            } else {
                // The editor owns the terminal; the database is not held open meanwhile.
                drop(s);
                let note = editor::prepare(&app, &entry, date, MissingDir::Fail)?;
                let kept = editor::edit(&app, &note)?;
                return emit(json!({"v": 1, "path": note.path, "exists": kept}), || {
                    if kept { note.path.display().to_string() } else { "empty note discarded".into() }
                });
            }
        }

        Command::Pomodoro { command } => {
            let lead = match command {
                PomodoroCommand::On => pomodoro::enable(&s, &ctx).map(|()| "pomodoro on".to_string()),
                PomodoroCommand::Off => pomodoro::disable(&s, &ctx).map(|()| "pomodoro off".to_string()),
                PomodoroCommand::Break => pomodoro::confirm(&s, &ctx).map(|phase| match phase {
                    snip_core::model::Phase::Break => "break started, timer paused".to_string(),
                    snip_core::model::Phase::Work => "back to work".to_string(),
                }),
                PomodoroCommand::Skip => pomodoro::skip(&s, &ctx).map(|_| "break skipped, next pomodoro started".to_string()),
            }?;
            let st = status::status(&s, &app.ctx())?;
            emit(&st, || format!("{lead}\n{}", status_line(&st)))?;
        }

        Command::Export { file } => {
            let document = serde_json::to_string_pretty(&export::export(&s, &ctx)?)?;
            match file {
                Some(file) => {
                    std::fs::write(&file, format!("{document}\n"))?;
                    emit(json!({"v": 1, "file": file}), || format!("exported to {}", file.display()))?;
                }
                None => println!("{document}"),
            }
        }
        Command::Import { file, replace, yes, merge: _ } => {
            let text = std::fs::read_to_string(&file).map_err(|e| Error::user("import", format!("{}: {e}", file.display())))?;
            let document: export::Export =
                serde_json::from_str(&text).map_err(|e| Error::user("invalid_import", format!("{}: {e}", file.display())))?;
            let changed = if replace {
                confirm("Replace all local data with the file? Records not in it are deleted, here and on synced devices.", yes)?;
                export::import_replace(&s, &ctx, &document)?
            } else {
                export::import_merge(&s, &ctx, &document)?
            };
            emit(json!({"v": 1, "changed": changed, "mode": if replace { "replace" } else { "merge" }}), || {
                format!("imported: {changed} records changed")
            })?;
        }
    }

    if mutating {
        syncer::spawn_detached(&app);
    }
    Ok(())
}

fn goal_json(s: &Store, goal: &snip_core::model::Goal) -> Result<Value> {
    let label = match goal.target_kind {
        TargetKind::Tag => format!("#{}", goal.target),
        TargetKind::Entry => s.entry(&goal.target)?.map(|e| e.slug).unwrap_or_else(|| goal.target.clone()),
    };
    Ok(json!({
        "id": goal.id,
        "target_kind": goal.target_kind,
        "target": goal.target,
        "label": label,
        "period": goal.period,
        "target_seconds": goal.minutes * 60,
    }))
}

fn stats_text(stats: &stats::Stats) -> String {
    let t = &stats.totals;
    let mut lines = vec![
        format!("{} · {} ({} to {})", stats.scope, stats.range, stats.from, stats.to),
        format!(
            "today {}   week {}   30 days {}   all time {}",
            parse::human(t.today_seconds),
            parse::human(t.week_seconds),
            parse::human(t.last_30_days_seconds),
            parse::human(t.all_time_seconds)
        ),
        format!(
            "in range {} over {} active days (average {}), {} sessions, longest {}",
            parse::human(t.range_seconds),
            t.active_days,
            parse::human(t.average_per_active_day_seconds),
            t.sessions,
            parse::human(t.longest_session_seconds)
        ),
        format!("streak {} days (longest {})", stats.streak.current, stats.streak.longest),
    ];
    if let Some(goal) = &stats.goal {
        lines.push(format!(
            "goal {} of {} this {}{}, streak {}",
            parse::human(goal.done_seconds),
            parse::human(goal.target_seconds),
            if goal.period == Period::Week { "week" } else { "day" },
            if goal.met { " (met)" } else { "" },
            goal.streak.unwrap_or(0)
        ));
    }
    let longest = stats.by_entry.first().map_or(0, |e| e.seconds).max(1);
    for share in stats.by_entry.iter().take(12) {
        let bar = "█".repeat((share.seconds * 24 / longest).max(1) as usize);
        lines.push(format!("  {:>9}  {bar} {}", parse::human(share.seconds), share.name));
    }
    lines.join("\n")
}

fn completions(shell: &str) -> Result<()> {
    // The script calls back into this binary, which is how entry names complete.
    std::env::set_var("COMPLETE", shell);
    match clap_complete::CompleteEnv::with_factory(Cli::command).try_complete(["snip"], None) {
        Ok(_) => Ok(()),
        Err(e) => Err(Error::user("completions", e.to_string().trim().to_string())),
    }
}
