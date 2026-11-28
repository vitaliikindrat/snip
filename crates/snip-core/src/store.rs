//! SQLite storage. One file holds every record plus the per-device meta
//! (device id, hybrid clock, sync cursor).

use crate::{
    hlc::Stamp,
    model::{Entry, Goal, Interval, Mode, Origin, Period, Phase, Record, State, TargetKind},
    Error, Result,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row};
use std::{cell::Cell, path::Path};

pub const SCHEMA_VERSION: i64 = 1;

const SCHEMA_V1: &str = "
CREATE TABLE entries (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    slug TEXT NOT NULL,
    tags TEXT NOT NULL DEFAULT '[]',
    notes_dir TEXT,
    archived INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0,
    dirty INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE intervals (
    id TEXT PRIMARY KEY,
    entry_id TEXT NOT NULL,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER,
    origin TEXT NOT NULL DEFAULT 'timer',
    updated_at TEXT NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0,
    dirty INTEGER NOT NULL DEFAULT 1
);
-- At most one running timer, enforced by the database itself.
CREATE UNIQUE INDEX intervals_one_open ON intervals ((end_ms IS NULL)) WHERE end_ms IS NULL AND deleted = 0;
CREATE INDEX intervals_start ON intervals (start_ms);
CREATE INDEX intervals_end ON intervals (end_ms);
CREATE INDEX intervals_entry ON intervals (entry_id, start_ms);
CREATE TABLE goals (
    id TEXT PRIMARY KEY,
    target_kind TEXT NOT NULL,
    target TEXT NOT NULL,
    period TEXT NOT NULL,
    minutes INTEGER NOT NULL,
    effective_from INTEGER NOT NULL,
    effective_to INTEGER,
    updated_at TEXT NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0,
    dirty INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    current_entry_id TEXT,
    mode TEXT NOT NULL,
    phase TEXT NOT NULL,
    phase_started_at INTEGER,
    completed INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL,
    dirty INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

const ENTRY: &str = "id, name, slug, tags, notes_dir, archived, updated_at, deleted";
const INTERVAL: &str = "id, entry_id, start_ms, end_ms, origin, updated_at, deleted";
const GOAL: &str = "id, target_kind, target, period, minutes, effective_from, effective_to, updated_at, deleted";

pub struct Store {
    conn: Connection,
    device: String,
    depth: Cell<u32>,
}

fn stamp_at(row: &Row, index: usize) -> rusqlite::Result<Stamp> {
    Ok(row.get::<_, String>(index)?.parse().unwrap_or_else(|_| Stamp::zero()))
}

fn entry_row(row: &Row) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: row.get(0)?,
        name: row.get(1)?,
        slug: row.get(2)?,
        tags: serde_json::from_str(&row.get::<_, String>(3)?).unwrap_or_default(),
        notes_dir: row.get(4)?,
        archived: row.get(5)?,
        updated_at: stamp_at(row, 6)?,
        deleted: row.get(7)?,
    })
}

fn interval_row(row: &Row) -> rusqlite::Result<Interval> {
    Ok(Interval {
        id: row.get(0)?,
        entry_id: row.get(1)?,
        start: row.get(2)?,
        end: row.get(3)?,
        origin: Origin::parse(&row.get::<_, String>(4)?),
        updated_at: stamp_at(row, 5)?,
        deleted: row.get(6)?,
    })
}

fn goal_row(row: &Row) -> rusqlite::Result<Goal> {
    Ok(Goal {
        id: row.get(0)?,
        target_kind: if row.get::<_, String>(1)? == "tag" { TargetKind::Tag } else { TargetKind::Entry },
        target: row.get(2)?,
        period: if row.get::<_, String>(3)? == "week" { Period::Week } else { Period::Day },
        minutes: row.get(4)?,
        effective_from: row.get(5)?,
        effective_to: row.get(6)?,
        updated_at: stamp_at(row, 7)?,
        deleted: row.get(8)?,
    })
}

impl Store {
    /// Opens (and creates or migrates) the database for reading and writing.
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Store::migrate(&conn, Some(path))?;
        Store::finish(conn)
    }

    /// Opens an existing, current database without the ability to write, for
    /// `status` and the other read commands. Anything else (no file yet, a
    /// pending migration) falls back to a normal open.
    pub fn open_read_only(path: &Path) -> Result<Store> {
        if path.exists() {
            if let Ok(conn) = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
                let version: rusqlite::Result<i64> = conn.query_row("PRAGMA user_version", [], |r| r.get(0));
                let device: rusqlite::Result<String> =
                    conn.query_row("SELECT value FROM meta WHERE key = 'device_id'", [], |r| r.get(0));
                if let (Ok(SCHEMA_VERSION), Ok(device)) = (version, device) {
                    conn.busy_timeout(std::time::Duration::from_secs(5))?;
                    return Ok(Store { conn, device, depth: Cell::new(0) });
                }
            }
        }
        Store::open(path)
    }

    /// An in-memory database, for tests and for simulating devices.
    pub fn memory() -> Result<Store> {
        let conn = Connection::open_in_memory()?;
        Store::migrate(&conn, None)?;
        Store::finish(conn)
    }

    fn migrate(conn: &Connection, path: Option<&Path>) -> Result<()> {
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(Error::user(
                "database_newer",
                format!(
                    "the database is at schema version {version}, this snip understands up to {SCHEMA_VERSION}; upgrade snip"
                ),
            ));
        }
        if version == SCHEMA_VERSION {
            return Ok(());
        }
        // Keep a copy of a database that already holds data before changing it.
        if let (Some(path), true) = (path, version > 0) {
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
            let mut backup = path.as_os_str().to_owned();
            backup.push(format!(".bak-{version}"));
            std::fs::copy(path, backup)?;
        }
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let run = || -> rusqlite::Result<()> {
            if version < 1 {
                conn.execute_batch(SCHEMA_V1)?;
            }
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)
        };
        match run() {
            Ok(()) => Ok(conn.execute_batch("COMMIT")?),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e.into())
            }
        }
    }

    fn finish(conn: Connection) -> Result<Store> {
        let existing: Option<String> =
            conn.query_row("SELECT value FROM meta WHERE key = 'device_id'", [], |r| r.get(0)).optional()?;
        let device = match existing {
            Some(device) => device,
            None => {
                let device = uuid::Uuid::now_v7().simple().to_string();
                conn.execute("INSERT OR IGNORE INTO meta (key, value) VALUES ('device_id', ?1)", [&device])?;
                conn.query_row("SELECT value FROM meta WHERE key = 'device_id'", [], |r| r.get(0))?
            }
        };
        Ok(Store { conn, device, depth: Cell::new(0) })
    }

    pub fn device(&self) -> &str {
        &self.device
    }

    /// Runs `f` in one transaction. Nested calls join the outer transaction.
    pub fn tx<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        if self.depth.get() > 0 {
            return f();
        }
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        self.depth.set(1);
        let result = f();
        self.depth.set(0);
        match result {
            Ok(value) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(value)
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// Changes whenever another connection commits; the TUI polls it.
    pub fn data_version(&self) -> Result<i64> {
        Ok(self.conn.query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }

    // Meta: per-device values that never sync.

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional()?)
    }

    pub fn set_meta(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(value) => self.conn.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
                [key, value],
            )?,
            None => self.conn.execute("DELETE FROM meta WHERE key = ?1", [key])?,
        };
        Ok(())
    }

    fn clock(&self) -> Result<(u64, u32)> {
        let last = self.meta("hlc")?.and_then(|s| s.parse::<Stamp>().ok());
        Ok(last.map(|s| (s.wall_ms, s.counter)).unwrap_or((0, 0)))
    }

    /// A fresh stamp for a write happening now.
    pub fn stamp(&self, now: i64) -> Result<Stamp> {
        let stamp = Stamp::next(self.clock()?, now.max(0) as u64, &self.device);
        self.set_meta("hlc", Some(&stamp.to_string()))?;
        Ok(stamp)
    }

    /// Moves the clock past a stamp seen from another device.
    pub fn observe(&self, stamp: &Stamp) -> Result<()> {
        if (stamp.wall_ms, stamp.counter) > self.clock()? {
            self.set_meta("hlc", Some(&stamp.to_string()))?;
        }
        Ok(())
    }

    // Raw writes: the record is stored exactly as given.

    pub fn write(&self, record: &Record, dirty: bool) -> Result<()> {
        match record {
            Record::Entry(e) => self.conn.execute(
                "INSERT INTO entries (id, name, slug, tags, notes_dir, archived, updated_at, deleted, dirty)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET name = ?2, slug = ?3, tags = ?4, notes_dir = ?5, archived = ?6,
                 updated_at = ?7, deleted = ?8, dirty = ?9",
                params![
                    e.id,
                    e.name,
                    e.slug,
                    serde_json::to_string(&e.tags)?,
                    e.notes_dir,
                    e.archived,
                    e.updated_at.to_string(),
                    e.deleted,
                    dirty
                ],
            )?,
            Record::Interval(i) => self.conn.execute(
                "INSERT INTO intervals (id, entry_id, start_ms, end_ms, origin, updated_at, deleted, dirty)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET entry_id = ?2, start_ms = ?3, end_ms = ?4, origin = ?5,
                 updated_at = ?6, deleted = ?7, dirty = ?8",
                params![i.id, i.entry_id, i.start, i.end, i.origin.as_str(), i.updated_at.to_string(), i.deleted, dirty],
            )?,
            Record::Goal(g) => self.conn.execute(
                "INSERT INTO goals (id, target_kind, target, period, minutes, effective_from, effective_to, updated_at, deleted, dirty)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(id) DO UPDATE SET target_kind = ?2, target = ?3, period = ?4, minutes = ?5,
                 effective_from = ?6, effective_to = ?7, updated_at = ?8, deleted = ?9, dirty = ?10",
                params![
                    g.id,
                    if g.target_kind == TargetKind::Tag { "tag" } else { "entry" },
                    g.target,
                    if g.period == Period::Week { "week" } else { "day" },
                    g.minutes,
                    g.effective_from,
                    g.effective_to,
                    g.updated_at.to_string(),
                    g.deleted,
                    dirty
                ],
            )?,
            Record::State(s) => self.conn.execute(
                "INSERT INTO state (id, current_entry_id, mode, phase, phase_started_at, completed, updated_at, dirty)
                 VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET current_entry_id = ?1, mode = ?2, phase = ?3, phase_started_at = ?4,
                 completed = ?5, updated_at = ?6, dirty = ?7",
                params![
                    s.current_entry_id,
                    if s.mode == Mode::Pomodoro { "pomodoro" } else { "countup" },
                    if s.phase == Phase::Break { "break" } else { "work" },
                    s.phase_started_at,
                    s.completed,
                    s.updated_at.to_string(),
                    dirty
                ],
            )?,
        };
        Ok(())
    }

    // Local writes: stamped now and marked for the next sync.

    pub fn put_entry(&self, entry: &mut Entry, now: i64) -> Result<()> {
        entry.updated_at = self.stamp(now)?;
        self.write(&Record::Entry(entry.clone()), true)
    }

    pub fn put_interval(&self, interval: &mut Interval, now: i64) -> Result<()> {
        interval.updated_at = self.stamp(now)?;
        self.write(&Record::Interval(interval.clone()), true)
    }

    pub fn put_goal(&self, goal: &mut Goal, now: i64) -> Result<()> {
        goal.updated_at = self.stamp(now)?;
        self.write(&Record::Goal(goal.clone()), true)
    }

    pub fn put_state(&self, state: &mut State, now: i64) -> Result<()> {
        state.updated_at = self.stamp(now)?;
        self.write(&Record::State(state.clone()), true)
    }

    // Reads. "Live" means not tombstoned.

    fn entries_where(&self, clause: &str) -> Result<Vec<Entry>> {
        let mut stmt = self.conn.prepare_cached(&format!("SELECT {ENTRY} FROM entries {clause}"))?;
        let rows = stmt.query_map([], entry_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Live entries, archived included, by name.
    pub fn entries(&self) -> Result<Vec<Entry>> {
        self.entries_where("WHERE deleted = 0 ORDER BY name, id")
    }

    pub fn entries_all(&self) -> Result<Vec<Entry>> {
        self.entries_where("ORDER BY id")
    }

    /// The entry with this id, tombstoned or not.
    pub fn entry(&self, id: &str) -> Result<Option<Entry>> {
        let mut stmt = self.conn.prepare_cached(&format!("SELECT {ENTRY} FROM entries WHERE id = ?1"))?;
        Ok(stmt.query_row([id], entry_row).optional()?)
    }

    fn intervals_where(&self, clause: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Interval>> {
        let mut stmt = self.conn.prepare_cached(&format!("SELECT {INTERVAL} FROM intervals {clause}"))?;
        let rows = stmt.query_map(args, interval_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Live intervals, oldest first.
    pub fn intervals(&self) -> Result<Vec<Interval>> {
        self.intervals_where("WHERE deleted = 0 ORDER BY start_ms, id", &[])
    }

    pub fn intervals_all(&self) -> Result<Vec<Interval>> {
        self.intervals_where("ORDER BY id", &[])
    }

    pub fn interval(&self, id: &str) -> Result<Option<Interval>> {
        Ok(self.intervals_where("WHERE id = ?1", &[&id])?.pop())
    }

    /// The running timer, if any.
    pub fn open_interval(&self) -> Result<Option<Interval>> {
        Ok(self.intervals_where("WHERE end_ms IS NULL AND deleted = 0", &[])?.pop())
    }

    /// Live intervals that end after `since` (or are still open), oldest first.
    pub fn intervals_since(&self, since: i64) -> Result<Vec<Interval>> {
        self.intervals_where("WHERE deleted = 0 AND (end_ms IS NULL OR end_ms > ?1) ORDER BY start_ms, id", &[&since])
    }

    pub fn intervals_of(&self, entry_id: &str) -> Result<Vec<Interval>> {
        self.intervals_where("WHERE deleted = 0 AND entry_id = ?1 ORDER BY start_ms, id", &[&entry_id])
    }

    /// The newest live intervals of an entry, newest first.
    pub fn recent_intervals_of(&self, entry_id: &str, limit: i64) -> Result<Vec<Interval>> {
        self.intervals_where(
            "WHERE deleted = 0 AND entry_id = ?1 ORDER BY start_ms DESC, id DESC LIMIT ?2",
            &[&entry_id, &limit],
        )
    }

    /// The first live interval that overlaps `[start, end)`, other than `except`.
    pub fn overlapping(&self, start: i64, end: i64, now: i64, except: Option<&str>) -> Result<Option<Interval>> {
        let except = except.unwrap_or("");
        Ok(self
            .intervals_where(
                "WHERE deleted = 0 AND id != ?1 AND start_ms < ?2 AND COALESCE(end_ms, MAX(?3, start_ms + 1)) > ?4
                 ORDER BY start_ms LIMIT 1",
                &[&except, &end, &now, &start],
            )?
            .pop())
    }

    fn goals_where(&self, clause: &str) -> Result<Vec<Goal>> {
        let mut stmt = self.conn.prepare_cached(&format!("SELECT {GOAL} FROM goals {clause}"))?;
        let rows = stmt.query_map([], goal_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Live goals, past versions included, oldest first.
    pub fn goals(&self) -> Result<Vec<Goal>> {
        self.goals_where("WHERE deleted = 0 ORDER BY effective_from, id")
    }

    pub fn goals_all(&self) -> Result<Vec<Goal>> {
        self.goals_where("ORDER BY id")
    }

    pub fn state(&self) -> Result<State> {
        let state = self
            .conn
            .query_row(
                "SELECT current_entry_id, mode, phase, phase_started_at, completed, updated_at FROM state WHERE id = 1",
                [],
                |row| {
                    Ok(State {
                        current_entry_id: row.get(0)?,
                        mode: if row.get::<_, String>(1)? == "pomodoro" { Mode::Pomodoro } else { Mode::Countup },
                        phase: if row.get::<_, String>(2)? == "break" { Phase::Break } else { Phase::Work },
                        phase_started_at: row.get(3)?,
                        completed: row.get(4)?,
                        updated_at: stamp_at(row, 5)?,
                    })
                },
            )
            .optional()?;
        Ok(state.unwrap_or_default())
    }

    // Sync bookkeeping.

    /// The stamp of the local copy of a record, if there is one.
    pub fn stamp_of(&self, kind: &str, id: &str) -> Result<Option<Stamp>> {
        let sql = match kind {
            "entry" => "SELECT updated_at FROM entries WHERE id = ?1",
            "interval" => "SELECT updated_at FROM intervals WHERE id = ?1",
            "goal" => "SELECT updated_at FROM goals WHERE id = ?1",
            // The singleton always exists: unwritten, it is older than any write.
            _ => return Ok(Some(self.state()?.updated_at)),
        };
        let text: Option<String> = self.conn.query_row(sql, [id], |r| r.get(0)).optional()?;
        Ok(text.and_then(|t| t.parse().ok()))
    }

    /// Every record written locally since it was last pushed.
    pub fn dirty(&self) -> Result<Vec<Record>> {
        let mut records: Vec<Record> = Vec::new();
        records.extend(self.entries_where("WHERE dirty = 1 ORDER BY id")?.into_iter().map(Record::Entry));
        records.extend(self.intervals_where("WHERE dirty = 1 ORDER BY id", &[])?.into_iter().map(Record::Interval));
        records.extend(self.goals_where("WHERE dirty = 1 ORDER BY id")?.into_iter().map(Record::Goal));
        let state_dirty: Option<bool> = self.conn.query_row("SELECT dirty FROM state WHERE id = 1", [], |r| r.get(0)).optional()?;
        if state_dirty == Some(true) {
            records.push(Record::State(self.state()?));
        }
        Ok(records)
    }

    /// Queues every record for the next push, for a relay that has to be refilled.
    pub fn mark_all_dirty(&self) -> Result<()> {
        self.conn.execute_batch(
            "UPDATE entries SET dirty = 1; UPDATE intervals SET dirty = 1; UPDATE goals SET dirty = 1; UPDATE state SET dirty = 1;",
        )?;
        Ok(())
    }

    /// Marks a record as pushed, unless it was written again in the meantime.
    pub fn clear_dirty(&self, record: &Record) -> Result<()> {
        let sql = match record {
            Record::Entry(_) => "UPDATE entries SET dirty = 0 WHERE id = ?1 AND updated_at = ?2",
            Record::Interval(_) => "UPDATE intervals SET dirty = 0 WHERE id = ?1 AND updated_at = ?2",
            Record::Goal(_) => "UPDATE goals SET dirty = 0 WHERE id = ?1 AND updated_at = ?2",
            Record::State(_) => "UPDATE state SET dirty = 0 WHERE ?1 = ?1 AND updated_at = ?2",
        };
        self.conn.execute(sql, params![record.id(), record.stamp().to_string()])?;
        Ok(())
    }
}
