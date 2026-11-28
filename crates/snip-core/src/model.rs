use crate::hlc::Stamp;
use serde::{Deserialize, Serialize};

pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub slug: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub notes_dir: Option<String>,
    #[serde(default)]
    pub archived: bool,
    pub updated_at: Stamp,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Timer,
    Manual,
    Capped,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Timer => "timer",
            Origin::Manual => "manual",
            Origin::Capped => "capped",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "manual" => Origin::Manual,
            "capped" => Origin::Capped,
            _ => Origin::Timer,
        }
    }
}

/// One unbroken stretch of time on an entry. `end == None` is the running timer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interval {
    pub id: String,
    pub entry_id: String,
    /// UTC milliseconds.
    pub start: i64,
    pub end: Option<i64>,
    pub origin: Origin,
    pub updated_at: Stamp,
    #[serde(default)]
    pub deleted: bool,
}

impl Interval {
    /// The end to use for time math: an open interval ends now, and never
    /// before its own start (the clock may have moved backwards).
    pub fn end_or(&self, now: i64) -> i64 {
        self.end.unwrap_or(now).max(self.start)
    }

    pub fn millis(&self, now: i64) -> i64 {
        self.end_or(now) - self.start
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetKind {
    Entry,
    Tag,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Period {
    Day,
    Week,
}

/// A time target for an entry (by id) or a tag, per logical day or per week.
/// A changed target closes this goal (`effective_to`) and opens a new one, so
/// past periods are judged by the goal in force at the time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    pub id: String,
    pub target_kind: TargetKind,
    pub target: String,
    pub period: Period,
    pub minutes: i64,
    pub effective_from: i64,
    pub effective_to: Option<i64>,
    pub updated_at: Stamp,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Countup,
    Pomodoro,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Work,
    Break,
}

/// The synced singleton: which entry is current, and the pomodoro state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub current_entry_id: Option<String>,
    pub mode: Mode,
    pub phase: Phase,
    pub phase_started_at: Option<i64>,
    pub completed: u32,
    pub updated_at: Stamp,
}

impl Default for State {
    fn default() -> Self {
        State {
            current_entry_id: None,
            mode: Mode::Countup,
            phase: Phase::Work,
            phase_started_at: None,
            completed: 0,
            updated_at: Stamp::zero(),
        }
    }
}

/// Any synced record, as it travels in a sync request, an export file, or the
/// relay's storage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Record {
    Entry(Entry),
    Interval(Interval),
    Goal(Goal),
    State(State),
}

impl Record {
    pub fn kind(&self) -> &'static str {
        match self {
            Record::Entry(_) => "entry",
            Record::Interval(_) => "interval",
            Record::Goal(_) => "goal",
            Record::State(_) => "state",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Record::Entry(e) => &e.id,
            Record::Interval(i) => &i.id,
            Record::Goal(g) => &g.id,
            Record::State(_) => "state",
        }
    }

    pub fn stamp(&self) -> &Stamp {
        match self {
            Record::Entry(e) => &e.updated_at,
            Record::Interval(i) => &i.updated_at,
            Record::Goal(g) => &g.updated_at,
            Record::State(s) => &s.updated_at,
        }
    }
}

/// `kubernetes in action book` becomes `kubernetes-in-action-book`.
pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-').to_string();
    if slug.is_empty() {
        "entry".to_string()
    } else {
        slug
    }
}

/// Tags are plain lowercase strings without spaces or a leading `#`.
pub fn clean_tag(tag: &str) -> String {
    tag.trim().trim_start_matches('#').to_lowercase().split_whitespace().collect::<Vec<_>>().join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slugify("kubernetes in action book"), "kubernetes-in-action-book");
        assert_eq!(slugify("  Guitar!  "), "guitar");
        assert_eq!(slugify("C++ / Rust"), "c-rust");
        assert_eq!(slugify("???"), "entry");
        assert_eq!(clean_tag("#Deep Work"), "deep-work");
    }
}
