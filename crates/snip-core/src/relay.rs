//! The server side of sync: a relay that keeps the newest version of each
//! record and hands devices what they have not seen. No timer logic.

use crate::{
    hlc::Stamp,
    model::Record,
    sync::{SyncRequest, SyncResponse, PROTOCOL},
};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

/// A push stamped further ahead of the server's clock than this is refused.
pub const MAX_CLOCK_AHEAD_MS: i64 = 10 * 60_000;

#[derive(Debug)]
pub enum RelayError {
    UpgradeClient { client: u32 },
    UpgradeServer { client: u32 },
    ClockAhead { minutes: i64 },
    Database(String),
}

impl RelayError {
    pub fn code(&self) -> &'static str {
        match self {
            RelayError::UpgradeClient { .. } => "upgrade_client",
            RelayError::UpgradeServer { .. } => "upgrade_server",
            RelayError::ClockAhead { .. } => "clock_ahead",
            RelayError::Database(_) => "database",
        }
    }
}

impl std::fmt::Display for RelayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RelayError::UpgradeClient { client } => {
                write!(f, "this server speaks sync protocol {PROTOCOL} and the client speaks {client}: upgrade the client")
            }
            RelayError::UpgradeServer { client } => {
                write!(f, "this server speaks sync protocol {PROTOCOL} and the client speaks {client}: upgrade the server")
            }
            RelayError::ClockAhead { minutes } => {
                write!(f, "a change is stamped {minutes} minutes ahead of the server's clock: fix the device clock")
            }
            RelayError::Database(e) => write!(f, "database error: {e}"),
        }
    }
}

impl From<rusqlite::Error> for RelayError {
    fn from(e: rusqlite::Error) -> Self {
        RelayError::Database(e.to_string())
    }
}

pub struct Relay {
    conn: Connection,
    epoch: String,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS records (
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    stamp TEXT NOT NULL,
    data TEXT NOT NULL,
    seq INTEGER NOT NULL,
    PRIMARY KEY (kind, id)
);
CREATE UNIQUE INDEX IF NOT EXISTS records_seq ON records (seq);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

impl Relay {
    pub fn open(path: &Path) -> Result<Relay, RelayError> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(SCHEMA)?;
        Relay::with_epoch(conn)
    }

    pub fn memory() -> Result<Relay, RelayError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Relay::with_epoch(conn)
    }

    /// The id this database was born with.
    fn with_epoch(conn: Connection) -> Result<Relay, RelayError> {
        conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('epoch', ?1)",
            [uuid::Uuid::now_v7().simple().to_string()],
        )?;
        let epoch = conn.query_row("SELECT value FROM meta WHERE key = 'epoch'", [], |r| r.get(0))?;
        Ok(Relay { conn, epoch })
    }

    /// Readiness: the database answers.
    pub fn ping(&self) -> Result<(), RelayError> {
        self.conn.query_row("SELECT COUNT(*) FROM records", [], |r| r.get::<_, i64>(0))?;
        Ok(())
    }

    /// Push and pull in one round trip. Each change is accepted if its stamp
    /// is newer than what the relay holds and then gets the next `seq`; the
    /// answer is every record whose `seq` is past the client's cursor.
    pub fn sync(&mut self, request: &SyncRequest, now: i64) -> Result<SyncResponse, RelayError> {
        if request.protocol > PROTOCOL {
            return Err(RelayError::UpgradeServer { client: request.protocol });
        }
        if request.protocol < PROTOCOL {
            return Err(RelayError::UpgradeClient { client: request.protocol });
        }
        if let Some(ahead) = request.changes.iter().map(|c| c.stamp().wall_ms as i64 - now).max() {
            if ahead > MAX_CLOCK_AHEAD_MS {
                return Err(RelayError::ClockAhead { minutes: ahead / 60_000 });
            }
        }

        let tx = self.conn.transaction()?;
        let mut seq: i64 = tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM records", [], |r| r.get(0))?;
        for change in &request.changes {
            let held: Option<String> = tx
                .query_row("SELECT stamp FROM records WHERE kind = ?1 AND id = ?2", [change.kind(), change.id()], |r| {
                    r.get(0)
                })
                .optional()?;
            let held = held.and_then(|s| s.parse::<Stamp>().ok());
            if held.is_some_and(|held| change.stamp() <= &held) {
                continue;
            }
            seq += 1;
            let data = serde_json::to_string(change).map_err(|e| RelayError::Database(e.to_string()))?;
            tx.execute(
                "INSERT INTO records (kind, id, stamp, data, seq) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(kind, id) DO UPDATE SET stamp = ?3, data = ?4, seq = ?5",
                params![change.kind(), change.id(), change.stamp().to_string(), data, seq],
            )?;
        }
        let changes: Vec<Record> = {
            let mut stmt = tx.prepare("SELECT data FROM records WHERE seq > ?1 ORDER BY seq")?;
            let rows = stmt.query_map([request.cursor], |r| r.get::<_, String>(0))?;
            let mut changes = Vec::new();
            for row in rows {
                let record = serde_json::from_str(&row?).map_err(|e| RelayError::Database(e.to_string()))?;
                changes.push(record);
            }
            changes
        };
        tx.commit()?;
        Ok(SyncResponse { cursor: seq, changes, epoch: Some(self.epoch.clone()) })
    }
}
