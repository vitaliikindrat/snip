//! Colours. The defaults are the terminal's own 16 ANSI colours, so the TUI
//! follows the terminal theme; `[theme]` in the config overrides a role.

use ratatui::style::{Color, Modifier, Style};
use std::collections::BTreeMap;

pub const ROLES: [&str; 8] = ["accent", "running", "paused", "due", "stale", "dim", "heat", "error"];

#[derive(Clone, Debug)]
pub struct Theme {
    /// Selection, the active tab, titles.
    pub accent: Color,
    pub running: Color,
    pub paused: Color,
    /// A pomodoro phase that is over.
    pub due: Color,
    /// A forgotten timer, and overlapping intervals.
    pub stale: Color,
    /// Secondary text.
    pub dim: Color,
    /// The heatmap and the bars.
    pub heat: Color,
    pub error: Color,
}

impl Theme {
    /// Unknown roles and colours come back so the user hears about them.
    pub fn new(overrides: &BTreeMap<String, String>) -> (Theme, Vec<String>) {
        let mut theme = Theme {
            accent: Color::Cyan,
            running: Color::Green,
            paused: Color::Yellow,
            due: Color::Magenta,
            stale: Color::Red,
            dim: Color::DarkGray,
            heat: Color::Green,
            error: Color::Red,
        };
        let mut unknown = Vec::new();
        for (role, name) in overrides {
            let Ok(color) = name.parse::<Color>() else {
                unknown.push(format!("{role} = {name:?}"));
                continue;
            };
            match role.as_str() {
                "accent" => theme.accent = color,
                "running" => theme.running = color,
                "paused" => theme.paused = color,
                "due" => theme.due = color,
                "stale" => theme.stale = color,
                "dim" => theme.dim = color,
                "heat" => theme.heat = color,
                "error" => theme.error = color,
                _ => unknown.push(role.clone()),
            }
        }
        (theme, unknown)
    }

    pub fn fg(color: Color) -> Style {
        Style::default().fg(color)
    }

    pub fn bold(color: Color) -> Style {
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    }

    pub fn dim(&self) -> Style {
        Style::default().fg(self.dim)
    }

    pub fn plain() -> Style {
        Style::default()
    }
}
