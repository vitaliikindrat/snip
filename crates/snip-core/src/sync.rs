//! The client side of sync: last-write-wins per record by hybrid clock
//! stamp, then deterministic repairs for the states that leaves behind.
//! No networking here; the binary carries the request.

use crate::{
    model::{Interval, Record},
    Result, Store,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const PROTOCOL: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncRequest {
    pub protocol: u32,
    pub device_id: String,
    pub cursor: i64,
    pub changes: Vec<Record>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncResponse {
    pub cursor: i64,
    pub changes: Vec<Record>,
    /// Names this relay's database. A relay that lost its data comes back
    /// with another one, and clients answer by sending everything again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Outcome {
    pub pushed: usize,
    pub pulled: usize,
}

/// What to send: every local write not yet pushed, and how far we have read.
pub fn request(s: &Store) -> Result<SyncRequest> {
    Ok(SyncRequest {
        protocol: PROTOCOL,
        device_id: s.device().to_string(),
        cursor: s.meta("sync_cursor")?.and_then(|c| c.parse().ok()).unwrap_or(0),
        changes: s.dirty()?,
    })
}

/// Merges the server's answer and records the sync.
pub fn complete(s: &Store, now: i64, sent: &SyncRequest, response: &SyncResponse) -> Result<Outcome> {
    s.tx(|| {
        for record in &sent.changes {
            s.clear_dirty(record)?;
        }
        let pulled = apply(s, now, &response.changes, false)?;
        // A relay that is not the one we knew (another epoch, or a cursor behind
        // ours) has none of our history: start over, so the next round pushes
        // every record and pulls from the beginning.
        let known = s.meta("sync_epoch")?;
        let replaced = match (&response.epoch, &known) {
            (Some(epoch), Some(known)) => epoch != known,
            _ => false,
        } || response.cursor < sent.cursor;
        if let Some(epoch) = &response.epoch {
            s.set_meta("sync_epoch", Some(epoch))?;
        }
        let cursor = if replaced {
            s.mark_all_dirty()?;
            0
        } else {
            response.cursor
        };
        s.set_meta("sync_cursor", Some(&cursor.to_string()))?;
        s.set_meta("last_sync_at", Some(&now.to_string()))?;
        s.set_meta("last_sync_error", None)?;
        Ok(Outcome { pushed: sent.changes.len(), pulled })
    })
}

/// Applies records from elsewhere (the server, an import file): each one
/// wins only if its stamp is newer than the local copy. Returns how many
/// were applied. `dirty` marks them for pushing, which an import needs and a
/// pull does not.
pub fn apply(s: &Store, now: i64, records: &[Record], dirty: bool) -> Result<usize> {
    s.tx(|| {
        let mut applied = 0;
        for record in records {
            s.observe(record.stamp())?;
            let local = s.stamp_of(record.kind(), record.id())?;
            if local.is_some_and(|local| record.stamp() <= &local) {
                continue;
            }
            match record {
                Record::Interval(interval) if interval.end.is_none() && !interval.deleted => {
                    apply_open(s, now, interval, dirty)?
                }
                _ => s.write(record, dirty)?,
            }
            applied += 1;
        }
        repair(s, now)?;
        Ok(applied)
    })
}

/// Two open intervals (the timer was started on two devices): the later
/// start wins, and the earlier one is closed at the later one's start.
fn apply_open(s: &Store, now: i64, incoming: &Interval, dirty: bool) -> Result<()> {
    match s.open_interval()? {
        Some(mut local) if local.id != incoming.id => {
            if (incoming.start, &incoming.id) >= (local.start, &local.id) {
                local.end = Some(incoming.start.max(local.start));
                s.put_interval(&mut local, now)?;
                s.write(&Record::Interval(incoming.clone()), dirty)
            } else {
                let mut closed = incoming.clone();
                closed.end = Some(local.start.max(closed.start));
                s.put_interval(&mut closed, now)
            }
        }
        _ => s.write(&Record::Interval(incoming.clone()), dirty),
    }
}

/// Puts the data set back inside the timer's rules after a merge. The
/// repairs are ordinary writes, so they sync back; every device makes the
/// same ones, so they converge.
pub fn repair(s: &Store, now: i64) -> Result<usize> {
    s.tx(|| {
        let mut repairs = 0;
        let entries = s.entries()?;

        // An interval whose entry was deleted is deleted too.
        for mut interval in s.intervals()? {
            if !entries.iter().any(|e| e.id == interval.entry_id) {
                interval.deleted = true;
                s.put_interval(&mut interval, now)?;
                repairs += 1;
            }
        }

        // Two live entries with the same name: both are kept, the one with
        // the later id gets a `-2` slug. `snip entry merge` combines them.
        let mut by_name: BTreeMap<String, Vec<&crate::model::Entry>> = BTreeMap::new();
        for entry in &entries {
            by_name.entry(entry.name.to_lowercase()).or_default().push(entry);
        }
        for group in by_name.values_mut().filter(|g| g.len() > 1) {
            group.sort_by(|a, b| a.id.cmp(&b.id));
            let base = crate::model::slugify(&group[0].name);
            for (index, entry) in group.iter().enumerate() {
                let slug = if index == 0 { base.clone() } else { format!("{base}-{}", index + 1) };
                if entry.slug != slug {
                    let mut entry = (*entry).clone();
                    entry.slug = slug;
                    s.put_entry(&mut entry, now)?;
                    repairs += 1;
                }
            }
        }

        // The current entry follows the running interval, and cannot be an
        // entry that no longer exists.
        let mut state = s.state()?;
        let wanted = match s.open_interval()? {
            Some(open) => Some(open.entry_id),
            None => state.current_entry_id.clone().filter(|id| entries.iter().any(|e| &e.id == id)),
        };
        if wanted != state.current_entry_id {
            state.current_entry_id = wanted;
            s.put_state(&mut state, now)?;
            repairs += 1;
        }
        Ok(repairs)
    })
}
