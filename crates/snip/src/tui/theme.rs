//! Colours. The defaults are the design's palette, in true colour, drawn on
//! the terminal's own background; `[theme]` in the config overrides a role.

use ratatui::style::{Color, Modifier, Style};
use std::collections::BTreeMap;

pub const ROLES: [&str; 21] = [
    "accent",
    "running",
    "paused",
    "due",
    "stale",
    "dim",
    "error",
    "text",
    "border",
    "border_dim",
    "selection",
    "tag",
    "good",
    "info",
    "badge",
    "heat0",
    "heat1",
    "heat2",
    "heat3",
    "heat4",
    "heat",
];

#[derive(Clone, Debug)]
pub struct Theme {
    /// Keys, the `snip` badge, bars in progress, popup borders.
    pub accent: Color,
    pub running: Color,
    pub paused: Color,
    /// A pomodoro phase that is over.
    pub due: Color,
    /// A forgotten timer, capped and overlapping intervals.
    pub stale: Color,
    /// Secondary text.
    pub dim: Color,
    pub error: Color,
    pub text: Color,
    /// The main panel's border, and the empty part of a bar.
    pub border: Color,
    /// The other panels' borders.
    pub border_dim: Color,
    /// Background of the selected row and of the active field.
    pub selection: Color,
    pub tag: Color,
    /// A goal that is met, a streak, "no overlap".
    pub good: Color,
    /// Breakdown bars and the normal-mode badge.
    pub info: Color,
    /// Text on a badge.
    pub badge: Color,
    /// The heatmap, from no time to the most.
    pub heat: [Color; 5],
}

const fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

impl Theme {
    /// Unknown roles and colours come back so the user hears about them.
    pub fn new(overrides: &BTreeMap<String, String>) -> (Theme, Vec<String>) {
        let mut theme = Theme {
            accent: rgb(0xe5a84b),
            running: rgb(0xe5a84b),
            paused: rgb(0x8b93a1),
            due: rgb(0xe5a84b),
            stale: rgb(0xe8847a),
            dim: rgb(0x8b93a1),
            error: rgb(0xe8847a),
            text: rgb(0xd7dae0),
            border: rgb(0x5d6675),
            border_dim: rgb(0x3a404c),
            selection: rgb(0x262c38),
            tag: rgb(0xb9a3ec),
            good: rgb(0x7fc98a),
            info: rgb(0x7aa7e8),
            badge: rgb(0x14161b),
            heat: [rgb(0x1f232b), rgb(0x2c4a35), rgb(0x3f7a4f), rgb(0x5fae70), rgb(0x8fe0a0)],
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
                "error" => theme.error = color,
                "text" => theme.text = color,
                "border" => theme.border = color,
                "border_dim" => theme.border_dim = color,
                "selection" => theme.selection = color,
                "tag" => theme.tag = color,
                "good" => theme.good = color,
                "info" => theme.info = color,
                "badge" => theme.badge = color,
                "heat0" => theme.heat[0] = color,
                "heat1" => theme.heat[1] = color,
                "heat2" => theme.heat[2] = color,
                "heat3" => theme.heat[3] = color,
                // `heat` alone is the older name for the brightest level.
                "heat4" | "heat" => theme.heat[4] = color,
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

    pub fn text(&self) -> Style {
        Style::default().fg(self.text)
    }

    /// Dark bold text on a coloured background: `snip`, `NOR`, a key.
    pub fn badge(&self, background: Color) -> Style {
        Style::default().fg(self.badge).bg(background).add_modifier(Modifier::BOLD)
    }
}
