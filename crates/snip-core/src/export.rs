//! Export, import and whole-state restore (which is also how the TUI undoes).

use crate::{
    model::{Entry, Goal, Interval, Record, State},
    parse, sync, Ctx, Error, Result, Store,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// One JSON document with every live record, ids and stamps included.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Export {
    pub v: u32,
    pub exported_at: String,
    pub entries: Vec<Entry>,
    pub intervals: Vec<Interval>,
    pub goals: Vec<Goal>,
    pub state: State,
}

pub fn export(s: &Store, ctx: &Ctx) -> Result<Export> {
    Ok(Export {
        v: 1,
        exported_at: parse::rfc3339(ctx.now, &ctx.tz),
        entries: s.entries()?,
        intervals: s.intervals()?,
        goals: s.goals()?,
        state: s.state()?,
    })
}

/// Checks the whole file before anything is written.
fn validate(s: &Store, file: &Export) -> Result<()> {
    let bad = |message: String| Error::user("invalid_import", message);
    if file.v != 1 {
        return Err(bad(format!("this file is export version {}, this snip reads version 1", file.v)));
    }
    let mut known: HashSet<String> = s.entries_all()?.into_iter().map(|e| e.id).collect();
    known.extend(file.entries.iter().map(|e| e.id.clone()));
    let mut ids = HashSet::new();
    for entry in &file.entries {
        if entry.name.trim().is_empty() || entry.id.is_empty() {
            return Err(bad(format!("entry {:?} has no name or no id", entry.id)));
        }
        if !ids.insert(&entry.id) {
            return Err(bad(format!("entry id {} appears twice", entry.id)));
        }
    }
    let mut ids = HashSet::new();
    for interval in &file.intervals {
        if !known.contains(&interval.entry_id) {
            return Err(bad(format!("interval {} belongs to an entry that is not in the file", interval.id)));
        }
        if interval.end.is_some_and(|end| end < interval.start) {
            return Err(bad(format!("interval {} ends before it starts", interval.id)));
        }
        if !ids.insert(&interval.id) {
            return Err(bad(format!("interval id {} appears twice", interval.id)));
        }
    }
    if file.intervals.iter().filter(|i| i.end.is_none() && !i.deleted).count() > 1 {
        return Err(bad("more than one interval is running".into()));
    }
    Ok(())
}

fn records(file: &Export) -> Vec<Record> {
    let mut records: Vec<Record> = Vec::new();
    records.extend(file.entries.iter().cloned().map(Record::Entry));
    records.extend(file.intervals.iter().cloned().map(Record::Interval));
    records.extend(file.goals.iter().cloned().map(Record::Goal));
    records.push(Record::State(file.state.clone()));
    records
}

/// Applies the file with the same last-write-wins rules as sync. Importing
/// your own export twice changes nothing. Returns how many records changed.
pub fn import_merge(s: &Store, ctx: &Ctx, file: &Export) -> Result<usize> {
    s.tx(|| {
        validate(s, file)?;
        sync::apply(s, ctx.now, &records(file), true)
    })
}

/// Makes local data equal to the file. Records not in the file are
/// tombstoned, and that propagates through sync. Returns how many records
/// changed.
pub fn import_replace(s: &Store, ctx: &Ctx, file: &Export) -> Result<usize> {
    s.tx(|| {
        validate(s, file)?;
        restore(s, ctx.now, file)
    })
}

/// Rewrites whatever differs from `target`, with fresh stamps so the result
/// wins everywhere.
pub fn restore(s: &Store, now: i64, target: &Export) -> Result<usize> {
    s.tx(|| {
        let mut changed = 0;
        let now_entries: HashMap<String, Entry> = s.entries_all()?.into_iter().map(|e| (e.id.clone(), e)).collect();
        let now_intervals: HashMap<String, Interval> =
            s.intervals_all()?.into_iter().map(|i| (i.id.clone(), i)).collect();
        let now_goals: HashMap<String, Goal> = s.goals_all()?.into_iter().map(|g| (g.id.clone(), g)).collect();

        // Tombstones first, so the one running slot is free before it is refilled.
        let keep: HashSet<&str> = target.intervals.iter().map(|i| i.id.as_str()).collect();
        for interval in now_intervals.values().filter(|i| !i.deleted && !keep.contains(i.id.as_str())) {
            let mut interval = interval.clone();
            interval.deleted = true;
            s.put_interval(&mut interval, now)?;
            changed += 1;
        }
        let keep: HashSet<&str> = target.entries.iter().map(|e| e.id.as_str()).collect();
        for entry in now_entries.values().filter(|e| !e.deleted && !keep.contains(e.id.as_str())) {
            let mut entry = entry.clone();
            entry.deleted = true;
            s.put_entry(&mut entry, now)?;
            changed += 1;
        }
        let keep: HashSet<&str> = target.goals.iter().map(|g| g.id.as_str()).collect();
        for goal in now_goals.values().filter(|g| !g.deleted && !keep.contains(g.id.as_str())) {
            let mut goal = goal.clone();
            goal.deleted = true;
            s.put_goal(&mut goal, now)?;
            changed += 1;
        }

        for entry in &target.entries {
            let same = now_entries.get(&entry.id).is_some_and(|e| Entry { updated_at: entry.updated_at.clone(), ..e.clone() } == *entry);
            if !same {
                s.put_entry(&mut entry.clone(), now)?;
                changed += 1;
            }
        }
        // Closed intervals before the running one, for the same reason as above.
        let mut intervals: Vec<&Interval> = target.intervals.iter().collect();
        intervals.sort_by_key(|i| i.end.is_none());
        for interval in intervals {
            let same = now_intervals
                .get(&interval.id)
                .is_some_and(|i| Interval { updated_at: interval.updated_at.clone(), ..i.clone() } == *interval);
            if !same {
                s.put_interval(&mut interval.clone(), now)?;
                changed += 1;
            }
        }
        for goal in &target.goals {
            let same = now_goals.get(&goal.id).is_some_and(|g| Goal { updated_at: goal.updated_at.clone(), ..g.clone() } == *goal);
            if !same {
                s.put_goal(&mut goal.clone(), now)?;
                changed += 1;
            }
        }
        let current = s.state()?;
        if (State { updated_at: target.state.updated_at.clone(), ..current }) != target.state {
            s.put_state(&mut target.state.clone(), now)?;
            changed += 1;
        }
        sync::repair(s, now)?;
        Ok(changed)
    })
}
