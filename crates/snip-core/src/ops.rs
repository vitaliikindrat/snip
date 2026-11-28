//! Entries, manual interval edits and goals: every change that is not the
//! timer itself.

use crate::{
    model::{clean_tag, new_id, slugify, Entry, Goal, Interval, Origin, Period, TargetKind},
    parse, Ctx, Error, Result, Store,
};

// Entries.

fn check_name(s: &Store, name: &str, except: Option<&str>) -> Result<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err(Error::user("invalid_name", "an entry needs a name"));
    }
    if s.entries()?.iter().any(|e| e.name.eq_ignore_ascii_case(&name) && Some(e.id.as_str()) != except) {
        return Err(Error::user("entry_exists", format!("an entry named {name:?} already exists")));
    }
    Ok(name)
}

/// A slug no other live entry uses: the plain slug, or `-2`, `-3`, ...
fn free_slug(s: &Store, name: &str, except: Option<&str>) -> Result<String> {
    let base = slugify(name);
    let taken: Vec<String> =
        s.entries()?.into_iter().filter(|e| Some(e.id.as_str()) != except).map(|e| e.slug).collect();
    let mut slug = base.clone();
    let mut n = 2;
    while taken.contains(&slug) {
        slug = format!("{base}-{n}");
        n += 1;
    }
    Ok(slug)
}

fn clean_tags(tags: &[String]) -> Vec<String> {
    let mut clean: Vec<String> = tags.iter().map(|t| clean_tag(t)).filter(|t| !t.is_empty()).collect();
    clean.sort();
    clean.dedup();
    clean
}

pub fn add_entry(s: &Store, ctx: &Ctx, name: &str, tags: &[String], notes_dir: Option<String>) -> Result<Entry> {
    s.tx(|| {
        let name = check_name(s, name, None)?;
        let mut entry = Entry {
            id: new_id(),
            slug: free_slug(s, &name, None)?,
            name,
            tags: clean_tags(tags),
            notes_dir: notes_dir.filter(|d| !d.is_empty()),
            archived: false,
            updated_at: crate::hlc::Stamp::zero(),
            deleted: false,
        };
        s.put_entry(&mut entry, ctx.now)?;
        Ok(entry)
    })
}

/// Finds one entry by slug, unambiguous slug prefix, or fuzzy match on the
/// name. Archived entries only match when `archived` is set.
pub fn resolve(s: &Store, query: &str, archived: bool) -> Result<Entry> {
    let pool: Vec<Entry> = s.entries()?.into_iter().filter(|e| archived || !e.archived).collect();
    let needle = query.trim().to_lowercase();
    let slug = slugify(&needle);
    if let Some(exact) = pool.iter().find(|e| e.slug == needle || e.slug == slug || e.id == needle) {
        return Ok(exact.clone());
    }
    let subsequence = |hay: &str| {
        let mut chars = hay.chars();
        needle.chars().filter(|c| !c.is_whitespace()).all(|c| chars.any(|h| h == c))
    };
    let stages: [&dyn Fn(&Entry) -> bool; 4] = [
        &|e| e.name.to_lowercase() == needle,
        &|e| e.slug.starts_with(&slug),
        &|e| e.name.to_lowercase().contains(&needle) || e.slug.contains(&slug),
        &|e| subsequence(&e.name.to_lowercase()),
    ];
    for stage in stages {
        let found: Vec<&Entry> = pool.iter().filter(|e| stage(e)).collect();
        match found.len() {
            0 => continue,
            1 => return Ok(found[0].clone()),
            _ => {
                let names: Vec<&str> = found.iter().map(|e| e.slug.as_str()).collect();
                return Err(Error::user(
                    "ambiguous_entry",
                    format!("{query:?} matches more than one entry: {}", names.join(", ")),
                ));
            }
        }
    }
    Err(Error::user("unknown_entry", format!("no entry matches {query:?}")))
}

pub struct EntryEdit {
    pub name: Option<String>,
    pub add_tags: Vec<String>,
    pub remove_tags: Vec<String>,
    /// `Some(None)` clears the link.
    pub notes_dir: Option<Option<String>>,
}

pub fn edit_entry(s: &Store, ctx: &Ctx, id: &str, edit: EntryEdit) -> Result<Entry> {
    s.tx(|| {
        let mut entry = live_entry(s, id)?;
        if let Some(name) = &edit.name {
            if id == VOID_ID && !name.trim().eq_ignore_ascii_case(VOID_NAME) {
                return Err(Error::user(
                    "void_entry",
                    "the void keeps its name; move its time with `snip entry merge void <entry>` or `snip log edit <id> --entry <entry>`",
                ));
            }
            entry.name = check_name(s, name, Some(id))?;
            entry.slug = free_slug(s, &entry.name, Some(id))?;
        }
        let remove = clean_tags(&edit.remove_tags);
        entry.tags.extend(edit.add_tags.iter().cloned());
        entry.tags = clean_tags(&entry.tags).into_iter().filter(|t| !remove.contains(t)).collect();
        if let Some(dir) = edit.notes_dir {
            entry.notes_dir = dir.filter(|d| !d.is_empty());
        }
        s.put_entry(&mut entry, ctx.now)?;
        Ok(entry)
    })
}

pub fn set_tags(s: &Store, ctx: &Ctx, id: &str, tags: &[String]) -> Result<Entry> {
    s.tx(|| {
        let mut entry = live_entry(s, id)?;
        entry.tags = clean_tags(tags);
        s.put_entry(&mut entry, ctx.now)?;
        Ok(entry)
    })
}

pub fn live_entry(s: &Store, id: &str) -> Result<Entry> {
    s.entry(id)?.filter(|e| !e.deleted).ok_or_else(|| Error::user("unknown_entry", "that entry no longer exists"))
}

pub fn set_archived(s: &Store, ctx: &Ctx, id: &str, archived: bool) -> Result<Entry> {
    s.tx(|| {
        let mut entry = live_entry(s, id)?;
        if archived && s.state()?.current_entry_id.as_deref() == Some(id) {
            return Err(Error::user("entry_current", "stop the timer before archiving its entry"));
        }
        entry.archived = archived;
        s.put_entry(&mut entry, ctx.now)?;
        Ok(entry)
    })
}

/// Tombstones the entry and all of its intervals.
pub fn delete_entry(s: &Store, ctx: &Ctx, id: &str) -> Result<Entry> {
    s.tx(|| {
        let mut entry = live_entry(s, id)?;
        for mut interval in s.intervals_of(id)? {
            interval.deleted = true;
            s.put_interval(&mut interval, ctx.now)?;
        }
        entry.deleted = true;
        s.put_entry(&mut entry, ctx.now)?;
        let mut state = s.state()?;
        if state.current_entry_id.as_deref() == Some(id) {
            state.current_entry_id = None;
            s.put_state(&mut state, ctx.now)?;
        }
        Ok(entry)
    })
}

/// Moves every interval of `from` onto `into` and deletes `from`.
pub fn merge_entries(s: &Store, ctx: &Ctx, from: &str, into: &str) -> Result<usize> {
    if from == into {
        return Err(Error::user("same_entry", "cannot merge an entry into itself"));
    }
    s.tx(|| {
        let mut source = live_entry(s, from)?;
        let mut target = live_entry(s, into)?;
        let moved = s.intervals_of(from)?;
        for interval in &moved {
            let mut interval = interval.clone();
            interval.entry_id = into.to_string();
            s.put_interval(&mut interval, ctx.now)?;
        }
        let mut tags = target.tags.clone();
        tags.extend(source.tags.iter().cloned());
        let tags = clean_tags(&tags);
        if tags != target.tags {
            target.tags = tags;
            s.put_entry(&mut target, ctx.now)?;
        }
        source.deleted = true;
        s.put_entry(&mut source, ctx.now)?;
        let mut state = s.state()?;
        if state.current_entry_id.as_deref() == Some(from) {
            state.current_entry_id = Some(into.to_string());
            s.put_state(&mut state, ctx.now)?;
        }
        Ok(moved.len())
    })
}

// Intervals.

/// Finds one interval by id, or by an unambiguous start or end of its id
/// (lists show the last eight characters).
pub fn resolve_interval(s: &Store, query: &str) -> Result<Interval> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Err(Error::user("unknown_interval", "an interval id is needed"));
    }
    let found: Vec<Interval> =
        s.intervals()?.into_iter().filter(|i| i.id.ends_with(&needle) || i.id.starts_with(&needle)).collect();
    match found.len() {
        0 => Err(Error::user("unknown_interval", format!("no interval has the id {query:?}"))),
        1 => Ok(found.into_iter().next().unwrap()),
        _ => Err(Error::user("ambiguous_interval", format!("{query:?} matches more than one interval"))),
    }
}

pub fn short_id(id: &str) -> &str {
    &id[id.len().saturating_sub(8)..]
}

fn describe(s: &Store, ctx: &Ctx, interval: &Interval) -> Result<String> {
    let name = s.entry(&interval.entry_id)?.map(|e| e.name).unwrap_or_else(|| "?".into());
    let end = match interval.end {
        Some(end) => parse::local(end, &ctx.tz, "%H:%M"),
        None => "now".into(),
    };
    Ok(format!(
        "{name} {} to {end} ({})",
        parse::local(interval.start, &ctx.tz, "%Y-%m-%d %H:%M"),
        short_id(&interval.id)
    ))
}

/// `end > start`, nothing in the future, no overlap with another interval.
pub fn validate(s: &Store, ctx: &Ctx, start: i64, end: Option<i64>, except: Option<&str>) -> Result<()> {
    if start > ctx.now || end.is_some_and(|e| e > ctx.now) {
        return Err(Error::user("in_future", "an interval cannot be in the future"));
    }
    if end.is_some_and(|e| e <= start) {
        return Err(Error::user("invalid_interval", "an interval must end after it starts"));
    }
    if let Some(other) = s.overlapping(start, end.unwrap_or(ctx.now.max(start + 1)), ctx.now, except)? {
        return Err(Error::user("overlap", format!("that overlaps {}", describe(s, ctx, &other)?)));
    }
    Ok(())
}

pub fn add_interval(s: &Store, ctx: &Ctx, entry_id: &str, start: i64, end: i64) -> Result<Interval> {
    s.tx(|| {
        live_entry(s, entry_id)?;
        validate(s, ctx, start, Some(end), None)?;
        let mut interval = Interval {
            id: new_id(),
            entry_id: entry_id.to_string(),
            start,
            end: Some(end),
            origin: Origin::Manual,
            updated_at: crate::hlc::Stamp::zero(),
            deleted: false,
        };
        s.put_interval(&mut interval, ctx.now)?;
        Ok(interval)
    })
}

/// Changes an interval's start, end or entry. The end of the running
/// interval cannot be set here; that is what `stop --at` is for.
pub fn edit_interval(
    s: &Store,
    ctx: &Ctx,
    id: &str,
    start: Option<i64>,
    end: Option<i64>,
    entry_id: Option<&str>,
) -> Result<Interval> {
    s.tx(|| {
        let mut interval = s
            .interval(id)?
            .filter(|i| !i.deleted)
            .ok_or_else(|| Error::user("unknown_interval", "that interval no longer exists"))?;
        if interval.end.is_none() && end.is_some() {
            return Err(Error::user("interval_running", "that interval is running; use `snip stop --at`"));
        }
        interval.start = start.unwrap_or(interval.start);
        interval.end = end.or(interval.end);
        if let Some(entry_id) = entry_id {
            live_entry(s, entry_id)?;
            interval.entry_id = entry_id.to_string();
        }
        validate(s, ctx, interval.start, interval.end, Some(id))?;
        s.put_interval(&mut interval, ctx.now)?;
        if interval.end.is_none() {
            let mut state = s.state()?;
            if state.current_entry_id.as_deref() != Some(&interval.entry_id) {
                state.current_entry_id = Some(interval.entry_id.clone());
                s.put_state(&mut state, ctx.now)?;
            }
        }
        Ok(interval)
    })
}

pub fn delete_interval(s: &Store, ctx: &Ctx, id: &str) -> Result<Interval> {
    s.tx(|| {
        let mut interval = s
            .interval(id)?
            .filter(|i| !i.deleted)
            .ok_or_else(|| Error::user("unknown_interval", "that interval no longer exists"))?;
        interval.deleted = true;
        s.put_interval(&mut interval, ctx.now)?;
        Ok(interval)
    })
}

// Goals.

/// The goal currently in force for a target, if any.
pub fn current_goal(goals: &[Goal], kind: TargetKind, target: &str) -> Option<Goal> {
    goals.iter().rev().find(|g| g.target_kind == kind && g.target == target && g.effective_to.is_none()).cloned()
}

/// Sets the target for an entry or tag. A changed target closes the old goal
/// and opens a new one, so history is judged by the goal of its time.
pub fn set_goal(s: &Store, ctx: &Ctx, kind: TargetKind, target: &str, period: Period, minutes: i64) -> Result<Goal> {
    if minutes <= 0 {
        return Err(Error::user("invalid_goal", "a goal needs a duration of at least a minute"));
    }
    s.tx(|| {
        if let Some(mut old) = current_goal(&s.goals()?, kind, target) {
            if old.period == period && old.minutes == minutes {
                return Ok(old);
            }
            old.effective_to = Some(ctx.now);
            s.put_goal(&mut old, ctx.now)?;
        }
        let mut goal = Goal {
            id: new_id(),
            target_kind: kind,
            target: target.to_string(),
            period,
            minutes,
            effective_from: ctx.now,
            effective_to: None,
            updated_at: crate::hlc::Stamp::zero(),
            deleted: false,
        };
        s.put_goal(&mut goal, ctx.now)?;
        Ok(goal)
    })
}

/// Ends the goal for a target. Past periods keep their verdict.
pub fn clear_goal(s: &Store, ctx: &Ctx, kind: TargetKind, target: &str) -> Result<Goal> {
    s.tx(|| {
        let mut goal = current_goal(&s.goals()?, kind, target)
            .ok_or_else(|| Error::nothing("there is no goal to remove"))?;
        goal.effective_to = Some(ctx.now);
        s.put_goal(&mut goal, ctx.now)?;
        Ok(goal)
    })
}

// The void: time on nothing in particular.

/// The void has the same id on every device, so starting it on two of them
/// before a sync still leaves one entry.
pub const VOID_ID: &str = "00000000-0000-7000-8000-000000000000";
pub const VOID_NAME: &str = "void";

/// The entry a bare timer runs on, created (or brought back) on first use.
/// It is an entry like any other: its time counts, shows in history and
/// stats, and can be moved onto a real entry later (`log edit --entry`,
/// `entry merge void <entry>`).
pub fn void_entry(s: &Store, ctx: &Ctx) -> Result<Entry> {
    s.tx(|| {
        let own = s.entry(VOID_ID)?;
        let named = || -> Result<Option<Entry>> {
            Ok(s.entries()?.into_iter().find(|e| e.name.eq_ignore_ascii_case(VOID_NAME)))
        };
        let mut entry = match own {
            Some(entry) if !entry.deleted => entry,
            // An entry the user named "void" themselves is the void too.
            own => match (named()?, own) {
                (Some(entry), _) => entry,
                (None, Some(deleted)) => deleted,
                (None, None) => Entry {
                    id: VOID_ID.to_string(),
                    name: VOID_NAME.to_string(),
                    slug: free_slug(s, VOID_NAME, None)?,
                    tags: Vec::new(),
                    notes_dir: None,
                    archived: true,
                    updated_at: crate::hlc::Stamp::zero(),
                    deleted: false,
                },
            },
        };
        if entry.deleted || entry.archived {
            entry.deleted = false;
            entry.archived = false;
            s.put_entry(&mut entry, ctx.now)?;
        }
        Ok(entry)
    })
}
