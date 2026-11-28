//! The normal-mode keymap. Every action has a name; `[keys]` in the config
//! maps a name to another key.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Down,
    Up,
    Left,
    Right,
    Goto,
    Start,
    Pause,
    Stop,
    Add,
    Rename,
    Tags,
    Goal,
    Archive,
    Delete,
    Edit,
    Undo,
    Note,
    Notes,
    Filter,
    Zen,
    Break,
    Sessions,
    Void,
    Scope,
    Leader,
    Command,
    Back,
    Quit,
}

/// Action, its name in `[keys]`, its default key, and what help says.
pub const ACTIONS: &[(Action, &str, &str, &str)] = &[
    (Action::Down, "down", "j", "move down"),
    (Action::Up, "up", "k", "move up"),
    (Action::Left, "left", "h", "stats: a week back"),
    (Action::Right, "right", "l", "stats: a week forward"),
    (Action::Goto, "goto", "g", "goto: t home, h history, s stats, g top, e end"),
    (Action::Start, "start", "enter", "start the selected entry"),
    (Action::Pause, "pause", "p", "pause or resume"),
    (Action::Stop, "stop", "s", "stop"),
    (Action::Add, "add", "a", "add an entry (home) or an interval (history)"),
    (Action::Rename, "rename", "r", "rename the entry"),
    (Action::Tags, "tags", "t", "edit tags"),
    (Action::Goal, "goal", "G", "set or clear the entry's goal"),
    (Action::Archive, "archive", "A", "archive or unarchive"),
    (Action::Delete, "delete", "d", "delete, with confirmation"),
    (Action::Edit, "edit", "e", "history: edit the interval"),
    (Action::Undo, "undo", "u", "undo the last change of this session"),
    (Action::Note, "note", "n", "open today's note"),
    (Action::Notes, "notes", "N", "list notes"),
    (Action::Filter, "filter", "/", "filter by name, or #tag"),
    (Action::Zen, "zen", "z", "zen mode"),
    (Action::Break, "break", "b", "pomodoro: take the break, or get back to work"),
    (Action::Sessions, "sessions", "v", "history: intervals or sessions"),
    (Action::Void, "void", "V", "start a bare timer, on nothing in particular"),
    (Action::Scope, "scope", "tab", "stats: cycle scope (1 to 5 pick the range)"),
    (Action::Leader, "leader", "space", "menu: s sync, p pomodoro, a archived, ? help"),
    (Action::Command, "command", ":", "command line: q, sync, export <file>, import <file>"),
    (Action::Back, "back", "esc", "back, close, leave zen"),
    (Action::Quit, "quit", "q", "quit"),
];

pub struct Keymap {
    keys: Vec<(String, Action)>,
}

impl Keymap {
    /// The defaults with the config's overrides. Names that are not actions
    /// come back so the user hears about the typo.
    pub fn new(overrides: &BTreeMap<String, String>) -> (Keymap, Vec<String>) {
        let mut keys: Vec<(String, Action)> = ACTIONS.iter().map(|(a, _, key, _)| (key.to_string(), *a)).collect();
        let mut unknown = Vec::new();
        for (name, key) in overrides {
            match ACTIONS.iter().position(|(_, n, _, _)| n == name) {
                Some(index) => keys[index].0 = normalize(key),
                None => unknown.push(name.clone()),
            }
        }
        (Keymap { keys }, unknown)
    }

    pub fn action(&self, key: &str) -> Option<Action> {
        let bound = self.keys.iter().find(|(k, _)| k == key).map(|(_, a)| *a);
        bound.or(match key {
            "down" => Some(Action::Down),
            "up" => Some(Action::Up),
            "left" => Some(Action::Left),
            "right" => Some(Action::Right),
            _ => None,
        })
    }

    pub fn key(&self, action: Action) -> &str {
        self.keys.iter().find(|(_, a)| *a == action).map_or("", |(k, _)| k.as_str())
    }
}

fn normalize(key: &str) -> String {
    match key {
        " " => "space".into(),
        k if k.chars().count() == 1 => k.to_string(),
        k => k.to_lowercase(),
    }
}

/// `j`, `G`, `enter`, `space`, `esc`, `tab`, `up`: how a key press is named.
pub fn name(key: &KeyEvent) -> Option<String> {
    if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
        return None;
    }
    Some(match key.code {
        KeyCode::Char(' ') => "space".into(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "enter".into(),
        KeyCode::Esc => "esc".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::BackTab => "backtab".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        _ => return None,
    })
}
