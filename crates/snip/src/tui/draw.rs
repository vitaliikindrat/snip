//! Drawing. Everything is laid out by hand on the buffer, so the columns
//! line up and each view can decide what to drop when the terminal is small.
//!
//! Every view but zen shares one chrome: a status line on top, boxed panels
//! with their titles set into the border, and a line of key hints below.

use super::{
    keys::{Action, ACTIONS},
    state::{minutes_text, tag_text, Confirm, EditForm, HistRow, Mode, NoteList, Tui, View},
    theme::Theme,
};
use jiff::civil::Date;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Widget},
    Frame,
};
use snip_core::{
    cal,
    model::{Origin, Period, Phase},
    notes, parse,
    stats::{self, GoalProgress, Range, Scope},
    timer::TimerState,
};

/// Below this the detail pane goes; well below it, only the status line is left.
const MIN_WIDTH: usize = 60;
const MIN_HEIGHT: usize = 16;

#[derive(Clone, Copy, Debug, Default)]
struct Area {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Area {
    fn bottom(&self) -> usize {
        self.y + self.h
    }

    fn right(&self) -> usize {
        self.x + self.w
    }
}

struct Pen<'a> {
    buf: &'a mut Buffer,
    width: usize,
    height: usize,
}

fn cells(text: &str) -> usize {
    Line::raw(text).width()
}

impl Pen<'_> {
    /// Writes text clipped to `max` cells and to the screen. Returns the
    /// column after it.
    fn put_max(&mut self, x: usize, y: usize, text: &str, style: Style, max: usize) -> usize {
        if y >= self.height || x >= self.width {
            return x;
        }
        let max = max.min(self.width - x);
        let (end, _) = self.buf.set_stringn(x as u16, y as u16, text, max, style);
        end as usize
    }

    fn put(&mut self, x: usize, y: usize, text: &str, style: Style) -> usize {
        self.put_max(x, y, text, style, usize::MAX)
    }

    /// Writes text so that it ends just before column `end`, never starting
    /// left of `min`.
    fn right(&mut self, end: usize, min: usize, y: usize, text: &str, style: Style) {
        let width = cells(text);
        if end >= width + min {
            self.put(end - width, y, text, style);
        }
    }

    fn line(&mut self, x: usize, y: usize, line: &Line, max: usize) {
        if y < self.height && x < self.width {
            self.buf.set_line(x as u16, y as u16, line, max.min(self.width - x) as u16);
        }
    }

    /// Gives a stretch of one row a background.
    fn fill(&mut self, x: usize, y: usize, w: usize, background: Color) {
        if y < self.height && x < self.width {
            let w = w.min(self.width - x);
            self.buf.set_style(Rect::new(x as u16, y as u16, w as u16, 1), Style::default().bg(background));
        }
    }

    /// A box with its title set into the top border at the left and a dim
    /// note at the right. Returns the inside, one cell clear of the border.
    fn panel(&mut self, area: Area, title: &str, info: &str, border: Color, title_style: Style, theme: &Theme) -> Area {
        if area.w < 6 || area.h < 3 {
            return Area::default();
        }
        let line = Theme::fg(border);
        let (left, right, top, bottom) = (area.x, area.right() - 1, area.y, area.bottom() - 1);
        let rule = "─".repeat(area.w - 2);
        self.put(left, top, &format!("┌{rule}┐"), line);
        self.put(left, bottom, &format!("└{rule}┘"), line);
        for y in top + 1..bottom {
            self.put(left, y, "│", line);
            self.put(right, y, "│", line);
        }
        let mut title_end = left + 2;
        if !title.is_empty() {
            title_end = self.put_max(left + 2, top, &format!(" {title} "), title_style, area.w - 4);
        }
        let info = format!(" {info} ");
        if cells(&info) > 2 && title_end + cells(&info) + 2 <= right {
            self.put(right - 1 - cells(&info), top, &info, theme.dim());
        }
        Area { x: area.x + 2, y: area.y + 1, w: area.w - 4, h: area.h - 2 }
    }

    /// A cleared box in the middle of the screen (or anchored to the bottom
    /// right), in the accent colour. Returns the inside.
    fn popup(&mut self, title: &str, width: usize, height: usize, corner: bool, theme: &Theme) -> Area {
        let w = (width + 4).min(self.width);
        let h = (height + 2).min(self.height.saturating_sub(2).max(1));
        let (x, y) = if corner {
            (self.width - w, self.height.saturating_sub(h + 1))
        } else {
            ((self.width - w) / 2, self.height.saturating_sub(h) / 2)
        };
        Clear.render(Rect::new(x as u16, y as u16, w as u16, h as u16), self.buf);
        self.panel(Area { x, y, w, h }, title, "", theme.accent, Theme::bold(theme.accent), theme)
    }
}

/// `1:11:50`, `42:10`, `0:00`: how the TUI writes every duration.
fn clock(seconds: i64) -> String {
    let s = seconds.max(0);
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// `3:45`: hours and minutes, where seconds would only be noise.
fn hours(seconds: i64) -> String {
    let s = seconds.max(0);
    format!("{}:{:02}", s / 3600, s / 60 % 60)
}

/// How many of `width` cells a value fills.
fn filled(done: i64, target: i64, width: usize) -> usize {
    if target <= 0 {
        0
    } else {
        ((done.max(0) as u128 * width as u128) / target as u128).min(width as u128) as usize
    }
}

fn day_text(date: Date) -> String {
    date.strftime("%a %d %b").to_string()
}

/// The design's 3×5 digits, and the colon.
const GLYPHS: [[&str; 5]; 11] = [
    ["111", "101", "101", "101", "111"],
    ["010", "110", "010", "010", "111"],
    ["111", "001", "111", "100", "111"],
    ["111", "001", "111", "001", "111"],
    ["101", "101", "111", "001", "001"],
    ["111", "100", "111", "001", "111"],
    ["111", "100", "111", "101", "111"],
    ["111", "001", "001", "001", "001"],
    ["111", "101", "111", "101", "111"],
    ["111", "101", "111", "001", "111"],
    ["0", "1", "0", "1", "0"],
];

/// The five pixel rows of a clock, one blank pixel between glyphs.
fn pixels(clock: &str) -> [String; 5] {
    let mut rows: [String; 5] = Default::default();
    for (i, c) in clock.chars().enumerate() {
        let glyph = match c {
            '0'..='9' => &GLYPHS[c as usize - '0' as usize],
            ':' => &GLYPHS[10],
            _ => continue,
        };
        for (row, pixels) in rows.iter_mut().zip(glyph) {
            if i > 0 {
                row.push('0');
            }
            row.push_str(pixels);
        }
    }
    rows
}

const SPARKS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

impl Tui {
    fn state_colour(&self) -> Color {
        let due = self.status.pomodoro.as_ref().is_some_and(|p| p.due);
        match self.status.state {
            _ if self.status.stale => self.theme.stale,
            _ if due => self.theme.due,
            TimerState::Running => self.theme.running,
            TimerState::Paused => self.theme.paused,
            TimerState::Idle => self.theme.dim,
        }
    }

    pub fn draw(&self, frame: &mut Frame) {
        let area = frame.area();
        let mut pen = Pen { buf: frame.buffer_mut(), width: area.width as usize, height: area.height as usize };
        let (width, height) = (pen.width, pen.height);
        if width == 0 || height == 0 {
            return;
        }
        let mut cursor = None;
        if width < 40 || height < 8 {
            // Too small for anything but the essentials.
            self.top_line(&mut pen, 0);
            if height > 1 {
                cursor = self.bottom_line(&mut pen, height - 1);
            }
        } else if self.zen {
            self.zen(&mut pen);
            self.popups(&mut pen);
        } else {
            self.top_line(&mut pen, 0);
            let body = Area { x: 0, y: 1, w: width, h: height - 2 };
            match self.view {
                View::Home => self.home(&mut pen, body),
                View::History => self.history(&mut pen, body),
                View::Stats => self.stats(&mut pen, body),
            }
            cursor = self.bottom_line(&mut pen, height - 1);
            cursor = self.popups(&mut pen).or(cursor);
        }
        if let Some((x, y)) = cursor {
            frame.set_cursor_position((x as u16, y as u16));
        }
    }

    // The chrome.

    /// `snip`, the timer, and on the right today's total and the sync result
    /// (on Stats: the scope and the range).
    fn top_line(&self, pen: &mut Pen, y: usize) {
        let t = &self.theme;
        let st = &self.status;
        let (dim, text) = (t.dim(), t.text());
        let colour = self.state_colour();
        let gap = || Span::raw("  ");
        let mut left: Vec<Span> = vec![Span::styled(" snip ", t.badge(t.accent)), gap()];
        match (&st.state, &st.entry) {
            (TimerState::Running, Some(entry)) => {
                left.push(Span::styled("▶ running", Theme::bold(colour)));
                left.push(gap());
                left.push(Span::styled(entry.name.clone(), text));
                left.push(gap());
                left.push(Span::styled(clock(st.interval_seconds), text.add_modifier(Modifier::BOLD)));
            }
            (TimerState::Paused, Some(entry)) => {
                left.push(Span::styled("‖ paused", Theme::bold(colour)));
                left.push(gap());
                left.push(Span::styled(entry.name.clone(), text));
            }
            _ => left.push(Span::styled("■ idle", dim)),
        }
        if st.stale {
            left.push(gap());
            left.push(Span::styled("stale", Theme::bold(t.stale)));
        }
        if st.entry.is_some() && self.view == View::Home {
            left.push(gap());
            left.push(Span::styled(format!("session {}", clock(st.session_seconds)), dim));
        }
        if let Some(p) = &st.pomodoro {
            left.push(gap());
            left.push(if p.due {
                let ask = if p.phase == Phase::Work { "break?" } else { "back to work?" };
                Span::styled(format!("{ask} press {}", self.keys.key(Action::Break)), Theme::bold(t.due))
            } else {
                let phase = if p.phase == Phase::Break { "break" } else { "work" };
                Span::styled(format!("{phase} {} left", clock(p.remaining_seconds)), dim)
            });
        }

        let mut right: Vec<Span> = Vec::new();
        if self.view == View::Stats && !self.zen {
            let on = text.bg(t.selection).add_modifier(Modifier::BOLD);
            let pick = |label: String, active: bool| {
                if active {
                    Span::styled(format!(" {label} "), on)
                } else {
                    Span::styled(format!(" {label} "), dim)
                }
            };
            let (scope, name) = &self.scopes[self.scope_selected];
            let short: String = name.chars().take(18).collect();
            // On a narrow terminal only what is selected is named.
            let wide = pen.width >= 110;
            right.push(Span::styled("scope", dim));
            if wide || *scope == Scope::All {
                right.push(pick("all".into(), *scope == Scope::All));
            }
            if wide || matches!(scope, Scope::Tag(_)) {
                let tag = matches!(scope, Scope::Tag(_));
                right.push(pick(if tag { short.clone() } else { "#tag".into() }, tag));
            }
            if wide || matches!(scope, Scope::Entry(_)) {
                let entry = matches!(scope, Scope::Entry(_));
                right.push(pick(if entry { short.clone() } else { "entry".into() }, entry));
            }
            right.push(Span::styled(" range", dim));
            for range in Range::ALL {
                if wide || range == self.range {
                    right.push(pick(range.name().into(), range == self.range));
                }
            }
        } else {
            right.push(Span::styled(format!("today {}", clock(st.today_seconds)), dim));
            let label = if self.syncing { Some("syncing…".to_string()) } else { self.sync_label.clone() };
            if let Some(label) = label {
                let fine = self.syncing || label.starts_with("synced");
                right.push(gap());
                right.push(Span::styled(label, if fine { dim } else { Theme::fg(t.stale) }));
            }
        }
        let right = Line::from(right);
        let reserved = if right.width() + 24 <= pen.width {
            pen.line(pen.width - 1 - right.width(), y, &right, right.width());
            right.width() + 2
        } else {
            0
        };
        pen.line(1, y, &Line::from(left), pen.width.saturating_sub(2 + reserved));
    }

    /// The mode badge, then the open field, the last message, or key hints;
    /// and where the list stands, at the right. Returns where the terminal
    /// cursor belongs when a field is open.
    fn bottom_line(&self, pen: &mut Pen, y: usize) -> Option<(usize, usize)> {
        let t = &self.theme;
        let (badge, colour) = match &self.mode {
            Mode::Normal => ("NOR", t.info),
            Mode::Input(input) => match input.label.as_str() {
                "/" => ("FND", t.accent),
                ":" => ("CMD", t.accent),
                _ => ("INS", t.good),
            },
            Mode::EditInterval(_) => ("INS", t.good),
            Mode::Goto => ("GTO", t.accent),
            Mode::Leader => ("MNU", t.accent),
            Mode::Help => ("HLP", t.accent),
            Mode::Notes(_) => ("NTS", t.accent),
            Mode::Confirm(..) | Mode::Stale | Mode::NotesDir(..) => ("ASK", t.accent),
        };
        let mut x = pen.put(1, y, &format!(" {badge} "), t.badge(colour)) + 2;

        if let Mode::Input(input) = &self.mode {
            x = pen.put(x, y, &input.label, Theme::fg(t.accent));
            // Keep the end of a long text in view.
            let room = pen.width.saturating_sub(x + 2);
            let mut shown = input.text.as_str();
            while cells(shown) > room {
                let mut chars = shown.chars();
                chars.next();
                shown = chars.as_str();
            }
            let end = pen.put(x, y, shown, t.text());
            return Some((end.min(pen.width - 1), y));
        }

        let place = match self.view {
            _ if !matches!(self.mode, Mode::Normal) => String::new(),
            View::Home if !self.home.is_empty() => format!("{}/{}", self.home_selected + 1, self.home.len()),
            View::History if !self.history.is_empty() => {
                format!("{}/{}", self.history_selected + 1, self.history.len())
            }
            View::Stats => format!("day starts {}", self.ctx.cfg.day_start),
            _ => String::new(),
        };
        let limit = pen.width.saturating_sub(cells(&place) + 3);
        pen.right(pen.width.saturating_sub(1), x + 8, y, &place, t.dim());

        if let Some((message, is_error)) = &self.message {
            let style = if *is_error { Theme::fg(t.error) } else { t.text() };
            pen.put_max(x, y, message, style, limit.saturating_sub(x));
            return None;
        }
        let key = |a: Action| self.keys.key(a).to_string();
        let hints: Vec<(String, &str)> = match (&self.mode, self.view) {
            (Mode::Goto, _) => [("t", "home"), ("h", "history"), ("s", "stats"), ("g", "top"), ("e", "end")]
                .map(|(k, label)| (k.to_string(), label))
                .to_vec(),
            (Mode::EditInterval(_), _) => {
                vec![("tab".into(), "next field"), ("enter".into(), "save"), ("esc".into(), "cancel")]
            }
            (Mode::Normal, View::Home) => vec![
                (key(Action::Start), "start"),
                (key(Action::Pause), "pause"),
                (key(Action::Stop), "stop"),
                (key(Action::Add), "add"),
                (key(Action::Void), "void"),
                (key(Action::Note), "note"),
                (key(Action::Zen), "zen"),
                (key(Action::Filter), "filter"),
                (key(Action::Goto), "goto"),
                (key(Action::Leader), "menu"),
            ],
            (Mode::Normal, View::History) => vec![
                (key(Action::Edit), "edit"),
                (key(Action::Add), "add manual"),
                (key(Action::Delete), "delete"),
                (key(Action::Undo), "undo"),
                (key(Action::Sessions), "sessions"),
                (key(Action::Filter), "filter"),
                (key(Action::Goto), "goto"),
            ],
            (Mode::Normal, View::Stats) => vec![
                (
                    format!("{} {} {} {}", key(Action::Left), key(Action::Down), key(Action::Up), key(Action::Right)),
                    "move day",
                ),
                (key(Action::Scope), "scope"),
                ("1-5".into(), "range"),
                (key(Action::Start), "open day in history"),
                (key(Action::Goto), "goto"),
            ],
            (Mode::Leader, _) => {
                vec![("s".into(), "sync"), ("p".into(), "pomodoro"), ("a".into(), "archived"), ("?".into(), "help")]
            }
            (Mode::Confirm(..), _) => vec![("y".into(), "delete"), ("n".into(), "cancel")],
            (Mode::Stale, _) => vec![("k".into(), "keep"), ("s".into(), "stop now"), ("t".into(), "stop at a time")],
            (Mode::NotesDir(..), _) => {
                vec![("c".into(), "create it"), ("d".into(), "use the default"), ("esc".into(), "cancel")]
            }
            (Mode::Notes(_), _) => vec![
                (format!("{} {}", key(Action::Down), key(Action::Up)), "move"),
                (key(Action::Start), "open"),
                (key(Action::Back), "close"),
            ],
            _ => vec![("any key".into(), "close")],
        };
        for (keys, label) in hints {
            if x + cells(&keys) + 1 + cells(label) > limit {
                break;
            }
            x = pen.put(x, y, &keys, Theme::fg(t.accent));
            x = pen.put(x + 1, y, label, t.text()) + 2;
        }
        None
    }

    /// A goal's bar: green and ticked when met, the accent colour up to where
    /// it stands otherwise.
    fn goal_bar(&self, pen: &mut Pen, x: usize, y: usize, goal: &GoalProgress, width: usize) -> usize {
        let t = &self.theme;
        if goal.met {
            return pen.put(x, y, &"█".repeat(width), Theme::fg(t.good));
        }
        let done = filled(goal.done_seconds, goal.target_seconds, width);
        let x = pen.put(x, y, &"█".repeat(done), Theme::fg(t.accent));
        pen.put(x, y, &"░".repeat(width - done), Theme::fg(t.border))
    }

    // Home.

    fn home(&self, pen: &mut Pen, body: Area) {
        let t = &self.theme;
        let (dim, text) = (t.dim(), t.text());
        let detail = pen.width >= MIN_WIDTH && pen.height >= MIN_HEIGHT;
        let list_width = if detail { body.w * 5 / 9 } else { body.w };
        let archived = self.summaries.iter().filter(|e| e.archived).count();
        let info = if self.filter.is_empty() {
            format!("{} · sorted by recent", self.home.len())
        } else {
            format!("/{} · {} of {}", self.filter, self.home.len(), self.summaries.len())
        };
        let list = Area { w: list_width, ..body };
        let inner = pen.panel(list, "Entries", &info, t.border, text.add_modifier(Modifier::BOLD), t);
        if detail {
            let side = Area { x: body.x + list_width + 1, w: body.w - list_width - 1, ..body };
            self.detail(pen, side);
        }
        if inner.h == 0 {
            return;
        }
        if self.home.is_empty() {
            let message = if self.summaries.is_empty() {
                format!("No entries yet. Press {} to add one.", self.keys.key(Action::Add))
            } else {
                "No entry matches.".to_string()
            };
            pen.put_max(inner.x, inner.y, &message, dim, inner.w);
            return;
        }

        // Columns, from the right: goal, today, tag; the name takes the rest.
        let goal_w = if inner.w >= 44 { 15 } else { 0 };
        let today_end = inner.right() - goal_w;
        let tag_w = if inner.w >= 62 { 12 } else { 0 };
        let tag_x = today_end.saturating_sub(9 + tag_w);
        let name_x = inner.x + 2;
        let name_room = tag_x.saturating_sub(name_x + 1);
        pen.put(name_x, inner.y, "name", dim);
        if tag_w > 0 {
            pen.put(tag_x, inner.y, "tag", dim);
        }
        pen.right(today_end, name_x + 5, inner.y, "today", dim);
        if goal_w > 0 {
            pen.put(today_end + 2, inner.y, "goal", dim);
        }

        let footer = usize::from(archived > 0 && inner.h >= 5);
        let rows = inner.h.saturating_sub(1 + footer);
        let offset = (self.home_selected + 1).saturating_sub(rows);
        let current = self.status.entry.as_ref().map(|e| e.id.as_str());
        for (row, &index) in self.home.iter().enumerate().skip(offset).take(rows) {
            let entry = &self.summaries[index];
            let y = inner.y + 1 + row - offset;
            let selected = row == self.home_selected;
            if selected {
                pen.fill(inner.x - 1, y, inner.w + 2, t.selection);
            }
            if current == Some(entry.id.as_str()) {
                let glyph = if self.status.state == TimerState::Running { "▶" } else { "‖" };
                pen.put(inner.x, y, glyph, Theme::fg(self.state_colour()));
            }
            let mut style = if entry.archived { dim } else { text };
            if selected {
                style = style.add_modifier(Modifier::BOLD);
            }
            let end = pen.put_max(name_x, y, &entry.name, style, name_room);
            if entry.archived && end + 11 <= name_x + name_room {
                pen.put(end + 1, y, "(archived)", dim);
            }
            if tag_w > 0 {
                pen.put_max(tag_x, y, &tag_text(&entry.tags), Theme::fg(t.tag), tag_w);
            }
            let today_style = if entry.today_seconds > 0 { text } else { dim };
            pen.right(today_end, name_x, y, &clock(entry.today_seconds), today_style);
            if goal_w > 0 {
                let x = today_end + 2;
                match &entry.goal {
                    Some(goal) => {
                        let end = self.goal_bar(pen, x, y, goal, 8);
                        let target = minutes_text(goal.target_seconds / 60);
                        if goal.met {
                            pen.put_max(end + 1, y, &format!("{target} ✓"), Theme::fg(t.good), goal_w - 11);
                        } else {
                            pen.put_max(end + 1, y, &target, text, goal_w - 11);
                        }
                    }
                    None => {
                        pen.put(x, y, "no goal", dim);
                    }
                }
            }
        }
        if footer == 1 {
            let leader = self.keys.key(Action::Leader);
            let note = if self.show_archived {
                format!("{archived} archived shown · {leader} a to hide")
            } else {
                format!("{archived} archived · {leader} a to show")
            };
            pen.put_max(inner.x, inner.bottom() - 1, &note, dim, inner.w);
        }
    }

    fn detail(&self, pen: &mut Pen, area: Area) {
        let t = &self.theme;
        let (dim, text) = (t.dim(), t.text());
        let Some(entry) = self.selected() else {
            pen.panel(area, "", "", t.border_dim, text, t);
            return;
        };
        let inner = pen.panel(area, &entry.name, "", t.border_dim, text.add_modifier(Modifier::BOLD), t);
        if inner.h == 0 {
            return;
        }
        let tz = &self.ctx.tz;
        let own: Vec<_> = self.data.intervals.iter().filter(|i| i.entry_id == entry.id).cloned().collect();
        let days = |n: u32| if n == 1 { "1 day".to_string() } else { format!("{n} days") };
        let since = own.first().map_or("never".to_string(), |i| parse::local(i.start, tz, "%b %d"));
        let streak_style = if entry.streak.current > 0 { Theme::fg(t.good) } else { text };

        // Two columns of label and value.
        let half = (inner.w.saturating_sub(3)) / 2;
        let grid: [[(&str, String, Style); 2]; 3] = [
            [("today", clock(entry.today_seconds), text), ("streak", days(entry.streak.current), streak_style)],
            [
                (if half >= 18 { "this week" } else { "week" }, clock(entry.week_seconds), text),
                ("longest", days(entry.streak.longest), text),
            ],
            [("total", clock(entry.total_seconds), text), ("since", since, text)],
        ];
        let mut y = inner.y;
        for row in &grid {
            if y >= inner.bottom() {
                return;
            }
            for (column, (label, value, style)) in row.iter().enumerate() {
                let x = inner.x + column * (half + 3);
                let end = if column == 0 { x + half } else { inner.right() };
                pen.put_max(x, y, label, dim, half);
                pen.right(end, x + cells(label) + 1, y, value, *style);
            }
            y += 1;
        }
        y += 1;

        if let (Some(goal), true) = (&entry.goal, y + 1 < inner.bottom()) {
            let per = if goal.period == Period::Week { "week" } else { "day" };
            let heading = format!("goal · {} per {per}", minutes_text(goal.target_seconds / 60));
            pen.put_max(inner.x, y, &heading, dim, inner.w);
            let done = format!(" {}{}", clock(goal.done_seconds), if goal.met { " ✓" } else { "" });
            let width = inner.w.saturating_sub(cells(&done)).min(24);
            let end = self.goal_bar(pen, inner.x, y + 1, goal, width);
            pen.put(end, y + 1, &done, text);
            y += 3;
        }

        // The footer names where the notes are.
        let bottom = inner.bottom().saturating_sub(1);
        if y < bottom {
            pen.put_max(inner.x, y, "recent sessions", dim, inner.w);
            y += 1;
            let sessions = stats::sessions(&own, self.ctx.cfg.session_gap_ms(), self.ctx.now);
            if sessions.is_empty() && y < bottom {
                pen.put(inner.x, y, "none yet", dim);
            }
            let today = self.ctx.cal().date_of(self.ctx.now);
            for session in sessions.iter().rev() {
                if y >= bottom {
                    break;
                }
                let day = if self.ctx.cal().date_of(session.start) == today {
                    "today".to_string()
                } else {
                    parse::local(session.start, tz, "%a %d")
                };
                let end = if session.running { "now".to_string() } else { parse::local(session.end, tz, "%H:%M") };
                pen.put(inner.x, y, &day, text);
                pen.put_max(inner.x + 8, y, &format!("{} – {end}", parse::local(session.start, tz, "%H:%M")), text, 13);
                pen.right(inner.right(), inner.x + 22, y, &clock(session.seconds), text);
                y += 1;
            }
        }
        if inner.h >= 6 {
            if let Some(full) = self.data.entry(&entry.id) {
                let dir = notes::dir_for(full, &self.ctx.cfg, &self.data_dir);
                let count = notes::list(&dir.dir, &self.ctx.cfg).len();
                let place = match (&full.notes_dir, self.ctx.cfg.notes.dirs.get(&full.slug)) {
                    (_, Some(over)) => over.clone(),
                    (Some(linked), None) => linked.clone(),
                    (None, None) => "default folder".to_string(),
                };
                let files = if count == 1 { "1 file".to_string() } else { format!("{count} files") };
                pen.put_max(inner.x, inner.bottom() - 1, &format!("notes · {place} · {files}"), dim, inner.w);
            }
        }
    }

    // History.

    fn history(&self, pen: &mut Pen, body: Area) {
        let t = &self.theme;
        let (dim, text) = (t.dim(), t.text());
        let tz = &self.ctx.tz;
        let cal = self.ctx.cal();
        let now = self.ctx.now;
        let kind = if self.history_sessions { "sessions" } else { "intervals" };
        let whose = if self.filter.is_empty() { "all entries".to_string() } else { format!("/{}", self.filter) };
        let info = format!("{kind} · {whose} · {}", self.history.len());
        let inner = pen.panel(body, "History", &info, t.border, text.add_modifier(Modifier::BOLD), t);
        if inner.h == 0 {
            return;
        }
        if self.history.is_empty() {
            pen.put_max(inner.x, inner.y, "Nothing tracked yet.", dim, inner.w);
            return;
        }
        let facts = |row: &HistRow| match row {
            HistRow::Interval { interval, .. } => {
                (interval.start, interval.end_or(now), interval.millis(now) / 1000, interval.end.is_none())
            }
            HistRow::Session(s) => (s.start, s.end, s.seconds, s.running),
        };

        // Rows under a header per day, newest day first.
        enum Shown {
            Day(Date, i64),
            Gap,
            Row(usize),
        }
        let roomy = inner.h >= 18;
        let mut shown: Vec<Shown> = Vec::new();
        let mut header = 0;
        for (index, row) in self.history.iter().enumerate() {
            let (start, _, seconds, _) = facts(row);
            let day = cal.date_of(start);
            match shown.get_mut(header) {
                Some(Shown::Day(open, total)) if *open == day => *total += seconds,
                _ => {
                    if roomy && !shown.is_empty() {
                        shown.push(Shown::Gap);
                    }
                    header = shown.len();
                    shown.push(Shown::Day(day, seconds));
                }
            }
            shown.push(Shown::Row(index));
        }
        let at = shown.iter().position(|s| matches!(s, Shown::Row(i) if *i == self.history_selected)).unwrap_or(0);
        let offset = (at + 1).saturating_sub(inner.h);

        // Columns, from the right: length, status, tag; the name takes the rest.
        let length_end = inner.right() - 1;
        let status_w = if inner.w >= 56 { 12 } else { 0 };
        let status_x = length_end.saturating_sub(9 + status_w);
        let tag_w = if inner.w >= 76 { 12 } else { 0 };
        let tag_x = status_x.saturating_sub(tag_w + usize::from(tag_w > 0));
        let name_x = inner.x + 16;
        let name_room = tag_x.saturating_sub(name_x + 1);
        let today = cal.date_of(now);
        for (line, item) in shown.iter().enumerate().skip(offset).take(inner.h) {
            let y = inner.y + line - offset;
            match item {
                Shown::Gap => {}
                Shown::Day(day, total) => {
                    let label = if *day == today { format!("{} · today", day_text(*day)) } else { day_text(*day) };
                    pen.put_max(inner.x, y, &label, dim, inner.w);
                    pen.right(length_end, inner.x + cells(&label) + 1, y, &clock(*total), dim);
                }
                Shown::Row(index) => {
                    let row = &self.history[*index];
                    let selected = *index == self.history_selected;
                    if selected {
                        pen.fill(inner.x - 1, y, inner.w + 2, t.selection);
                    }
                    let (start, end, seconds, running) = facts(row);
                    let until = if running { "now".to_string() } else { parse::local(end, tz, "%H:%M") };
                    pen.put(inner.x, y, &format!("{} – {until}", parse::local(start, tz, "%H:%M")), text);
                    let entry = match row {
                        HistRow::Interval { interval, .. } => self.data.entry(&interval.entry_id),
                        HistRow::Session(s) => self.data.entry(&s.entry_id),
                    };
                    let name_style = if selected { text.add_modifier(Modifier::BOLD) } else { text };
                    pen.put_max(name_x, y, entry.map_or("?", |e| e.name.as_str()), name_style, name_room);
                    if tag_w > 0 {
                        let tags = entry.map(|e| tag_text(&e.tags)).unwrap_or_default();
                        pen.put_max(tag_x, y, &tags, Theme::fg(t.tag), tag_w);
                    }
                    if status_w > 0 {
                        let (label, style) = match row {
                            _ if running => ("running".to_string(), Theme::fg(t.running)),
                            HistRow::Interval { conflict: true, .. } => ("overlaps".to_string(), Theme::fg(t.stale)),
                            HistRow::Interval { interval, .. } => match interval.origin {
                                Origin::Capped => ("capped".to_string(), Theme::fg(t.stale)),
                                Origin::Manual => ("manual".to_string(), dim),
                                Origin::Timer => (String::new(), dim),
                            },
                            HistRow::Session(s) if s.intervals > 1 => (format!("{} parts", s.intervals), dim),
                            HistRow::Session(_) => (String::new(), dim),
                        };
                        pen.put_max(status_x, y, &label, style, status_w);
                    }
                    pen.right(length_end, name_x, y, &clock(seconds), text);
                }
            }
        }
    }

    /// The interval editor: a field per line, the active one drawn as an
    /// input. Returns where the terminal cursor belongs.
    fn edit_form(&self, pen: &mut Pen, form: &EditForm) -> Option<(usize, usize)> {
        let t = &self.theme;
        let (dim, text) = (t.dim(), t.text());
        let inner = pen.popup("Edit interval", 54, 6 + usize::from(form.capped), false, t);
        if inner.h == 0 {
            return None;
        }
        let value_x = inner.x + 8;
        let room = inner.w.saturating_sub(8);
        let mut cursor = None;
        for (i, label) in ["entry", "start", "end"].iter().enumerate() {
            let y = inner.y + i;
            pen.put(inner.x, y, label, dim);
            let value = &form.fields[i];
            let mut end = if i == form.active {
                // Keep the end of a long value in view.
                let mut shown = value.as_str();
                while cells(shown) + 3 > room {
                    let mut chars = shown.chars();
                    chars.next();
                    shown = chars.as_str();
                }
                pen.fill(value_x, y, cells(shown) + 3, t.selection);
                let end = pen.put(value_x + 1, y, shown, text);
                pen.put(end, y, " ", Style::default().bg(t.text));
                cursor = Some((end.min(pen.width.saturating_sub(1)), y));
                end + 2
            } else {
                pen.put_max(value_x, y, value, text, room)
            };
            if value.trim() != form.was[i] && !form.was[i].is_empty() {
                end = pen.put_max(
                    end + 1,
                    y,
                    &format!("was {}", form.was[i]),
                    dim,
                    inner.right().saturating_sub(end + 1),
                );
            }
            let _ = end;
        }
        let y = inner.y + 3;
        pen.put(inner.x, y, "length", dim);
        match self.check_form(form) {
            Ok(check) => {
                let seconds = (check.end.unwrap_or(self.ctx.now).max(check.start) - check.start) / 1000;
                let end = pen.put(value_x, y, &clock(seconds), text);
                pen.put_max(end + 1, y, "no overlap", Theme::fg(t.good), inner.right().saturating_sub(end + 1));
            }
            Err(e) => {
                // Without the id the message ends on: the row is on screen.
                let message = match e.message.rsplit_once(" (") {
                    Some((before, id)) if id.len() == 9 && id.ends_with(')') => before,
                    _ => e.message.as_str(),
                };
                pen.put_max(value_x, y, message, Theme::fg(t.error), room);
            }
        }
        let mut y = y + 1;
        if form.capped {
            let note = format!("Capped at {} because the timer was left running.", self.ctx.cfg.stale_after);
            pen.put_max(inner.x, y, &note, dim, inner.w);
            y += 1;
        }
        let mut x = inner.x;
        for (key, label) in [("tab", "next field"), ("enter", "save"), ("esc", "cancel")] {
            x = pen.put(x, y + 1, key, Theme::fg(t.accent));
            x = pen.put(x + 1, y + 1, label, text) + 2;
        }
        cursor
    }

    // Stats.

    fn stats(&self, pen: &mut Pen, body: Area) {
        let (Some(year), Some(ranged)) = (&self.year, &self.ranged) else { return };
        let t = &self.theme;
        let (dim, text) = (t.dim(), t.text());
        let bold = text.add_modifier(Modifier::BOLD);
        let cal = self.ctx.cal();
        let today = cal.date_of(self.ctx.now);

        // Activity: 53 weeks by 7 days, the current week last.
        let activity = Area { h: body.h.min(11), ..body };
        let info = format!("{} active days of {}", year.totals.active_days, year.days.len());
        let inner = pen.panel(activity, "Activity", &info, t.border, bold, t);
        if inner.h >= 8 {
            let cell = if inner.w >= 5 + 53 * 2 { 2 } else { 1 };
            let weeks = (inner.w.saturating_sub(5) / cell).min(53) as i64;
            let grid = cal::add_days(self.grid_start(), (53 - weeks) * 7);
            let level_of = |date: Date| year.days.iter().find(|d| d.day == date);
            let map_x = inner.x + 5;
            let map_y = inner.y + 1;
            let mut label_end = 0;
            for column in 0..weeks {
                let first = cal::add_days(grid, column * 7);
                let cx = map_x + column as usize * cell;
                if (0..7).any(|r| cal::add_days(first, r).day() == 1) && cx >= label_end {
                    let month = cal::add_days(first, 6).strftime("%b").to_string();
                    label_end = pen.put_max(cx, inner.y, &month, dim, inner.right().saturating_sub(cx)) + 1;
                }
                for row in 0..7 {
                    let date = cal::add_days(first, row);
                    if date > today {
                        continue;
                    }
                    let level = level_of(date).map_or(0, |d| d.level).min(4) as usize;
                    let y = map_y + row as usize;
                    if date == self.cursor {
                        pen.put(cx, y, "▣", bold);
                    } else {
                        pen.put(cx, y, "■", Theme::fg(t.heat[level]));
                    }
                }
            }
            for row in [0, 2, 4, 6] {
                let name = cal::add_days(grid, row).strftime("%a").to_string();
                pen.put(inner.x, map_y + row as usize, &name, dim);
            }

            // Under the map: the day the cursor is on, and the legend.
            let y = map_y + 7;
            if y < inner.bottom() {
                let seconds = level_of(self.cursor).map_or(0, |d| d.seconds);
                let mut x = pen.put(inner.x, y, &day_text(self.cursor), bold) + 2;
                x = pen.put(x, y, &clock(seconds), text) + 2;
                let legend = inner.w >= 70;
                let limit = inner.right().saturating_sub(if legend { 18 } else { 0 });
                let mut per_entry: Vec<(&str, i64)> = Vec::new();
                for session in &self.day_sessions {
                    let name = self.data.entry(&session.entry_id).map_or("?", |e| e.name.as_str());
                    match per_entry.iter_mut().find(|(n, _)| *n == name) {
                        Some(found) => found.1 += session.seconds,
                        None => per_entry.push((name, session.seconds)),
                    }
                }
                per_entry.sort_by_key(|(_, seconds)| std::cmp::Reverse(*seconds));
                let parts: Vec<String> = per_entry.iter().map(|(n, s)| format!("{n} {}", hours(*s))).collect();
                let summary = if parts.is_empty() { "nothing tracked".to_string() } else { parts.join(" · ") };
                pen.put_max(x, y, &summary, dim, limit.saturating_sub(x));
                if legend {
                    let mut x = pen.put(inner.right() - 17, y, "less ", dim);
                    for colour in t.heat {
                        x = pen.put(x, y, "■", Theme::fg(colour));
                    }
                    pen.put(x + 1, y, "more", dim);
                }
            }
        }

        // Three panels of numbers for the chosen range.
        let below = Area { y: activity.bottom(), h: body.h - activity.h, ..body };
        if below.h < 4 {
            return;
        }
        let columns: usize = if below.w >= 96 {
            3
        } else if below.w >= 60 {
            2
        } else {
            1
        };
        let first_w = if columns == 3 { (below.w - 2) * 4 / 14 } else { (below.w - (columns - 1)) / columns };
        let other_w = if columns == 3 { (below.w - 2 - first_w) / 2 } else { first_w };
        let place = |n: usize| -> Area {
            match n {
                0 => Area { w: first_w, ..below },
                1 => Area { x: below.x + first_w + 1, w: other_w, ..below },
                _ => Area { x: below.x + first_w + other_w + 2, w: below.w - first_w - other_w - 2, ..below },
            }
        };
        let pair = |pen: &mut Pen, inner: Area, y: usize, label: &str, value: &str, style: Style| {
            if y < inner.bottom() {
                pen.put_max(inner.x, y, label, dim, inner.w);
                pen.right(inner.right(), inner.x + cells(label) + 1, y, value, style);
            }
        };

        let totals = &ranged.totals;
        let inner = pen.panel(place(0), "Totals", "", t.border_dim, bold, t);
        let range_label = match self.range {
            Range::D7 => "last 7 days",
            Range::D30 => "in range (30d)",
            Range::D90 => "last 90 days",
            Range::Y1 => "last year",
            Range::All => "all time",
        };
        let rows = [
            ("today", clock(totals.today_seconds)),
            ("this week", clock(totals.week_seconds)),
            ("last 30 days", clock(totals.last_30_days_seconds)),
            (range_label, clock(totals.range_seconds)),
            ("", String::new()),
            ("per active day", clock(totals.average_per_active_day_seconds)),
            ("longest session", clock(totals.longest_session_seconds)),
            ("sessions", totals.sessions.to_string()),
        ];
        let mut y = inner.y;
        for (label, value) in &rows {
            // The range row repeats the one above it at 30 days.
            if !(self.range == Range::D30 && *label == range_label) {
                pair(pen, inner, y, label, value, text);
                y += 1;
            }
        }

        if columns >= 2 {
            let inner = pen.panel(place(1), "Streaks and goals", "", t.border_dim, bold, t);
            let days = |n: u32| if n == 1 { "1 day".to_string() } else { format!("{n} days") };
            let streak = if ranged.streak.current > 0 { Theme::fg(t.good) } else { text };
            pair(pen, inner, inner.y, "current streak", &days(ranged.streak.current), streak);
            pair(pen, inner, inner.y + 1, "longest streak", &days(ranged.streak.longest), text);
            let mut y = inner.y + 3;
            if self.goals.is_empty() && y < inner.bottom() {
                pen.put_max(inner.x, y, "no goals in this scope", dim, inner.w);
            }
            for goal in &self.goals {
                if y + 1 >= inner.bottom() {
                    break;
                }
                let p = &goal.progress;
                // A long name gives way before the target does.
                match goal.label.rsplit_once(" · ") {
                    Some((name, target)) if cells(&goal.label) > inner.w => {
                        let room = inner.w.saturating_sub(cells(target) + 3);
                        let end = pen.put_max(inner.x, y, name, dim, room);
                        pen.put_max(end, y, &format!(" · {target}"), dim, inner.right().saturating_sub(end));
                    }
                    _ => {
                        pen.put_max(inner.x, y, &goal.label, dim, inner.w);
                    }
                }
                let end = self.goal_bar(pen, inner.x, y + 1, p, 12);
                let state = if p.met {
                    pen.put(end + 1, y + 1, "✓", Theme::fg(t.good));
                    let unit = if p.period == Period::Week { "weeks" } else { "days" };
                    format!("met {} {unit} running", p.streak.unwrap_or(1).max(1))
                } else {
                    format!("{} of {}", hours(p.done_seconds), hours(p.target_seconds))
                };
                pen.right(inner.right(), inner.x + 15, y + 1, &state, text);
                y += 3;
            }
        }

        if columns == 3 {
            let inner = pen.panel(place(2), "Breakdown", "", t.border_dim, bold, t);
            if inner.h == 0 {
                return;
            }
            let bars = Theme::fg(t.info);
            let room = (inner.h.saturating_sub(1) / 2).max(1);
            let largest = ranged.by_entry.first().map_or(0, |e| e.seconds);
            // The last pair of lines is "N more" when not everything fits.
            let fits = if ranged.by_entry.len() > room { room.saturating_sub(1) } else { room };
            let mut y = inner.y;
            for share in ranged.by_entry.iter().take(fits) {
                pen.put_max(inner.x, y, &share.name, text, inner.w.saturating_sub(10));
                pen.right(inner.right(), inner.x, y, &hours(share.seconds), text);
                let width = filled(share.seconds, largest, inner.w).max(1);
                pen.put(inner.x, y + 1, &"█".repeat(width), bars);
                y += 2;
            }
            if ranged.by_entry.len() > fits && y < inner.bottom().saturating_sub(1) {
                let rest: i64 = ranged.by_entry.iter().skip(fits).map(|e| e.seconds).sum();
                pen.put(inner.x, y, &format!("{} more", ranged.by_entry.len() - fits), dim);
                pen.right(inner.right(), inner.x, y, &hours(rest), dim);
            }
            if ranged.by_entry.is_empty() {
                pen.put_max(inner.x, inner.y, "nothing in this range", dim, inner.w);
            }
            let y = inner.bottom() - 1;
            let most = ranged.by_weekday.iter().map(|w| w.seconds).max().unwrap_or(0);
            let mut x = pen.put(inner.x, y, "by weekday", dim) + 1;
            for day in &ranged.by_weekday {
                let initial = day.weekday[..1].to_uppercase();
                x = pen.put(x, y, &initial, text);
                let spark = if day.seconds <= 0 || most <= 0 { " " } else { SPARKS[filled(day.seconds, most, 7)] };
                x = pen.put(x, y, spark, bars) + 1;
            }
        }
    }

    // Zen.

    fn zen(&self, pen: &mut Pen) {
        let t = &self.theme;
        let st = &self.status;
        let (dim, text) = (t.dim(), t.text());
        let paused = st.state != TimerState::Running;
        let due = st.pomodoro.as_ref().filter(|p| p.due);
        let shown = match &st.pomodoro {
            // A phase that is over shows its full length; the overrun is below.
            Some(p) if p.due => clock_padded(p.length_seconds),
            Some(p) => clock_padded(p.remaining_seconds),
            None => clock(st.session_seconds),
        };
        let colour = match (due, paused) {
            (Some(_), _) => t.due,
            (None, true) => t.dim,
            (None, false) => t.text,
        };
        let centre = |pen: &mut Pen, y: usize, line: &Line| {
            let width = line.width().min(pen.width);
            pen.line((pen.width - width) / 2, y, line, width);
        };

        // The largest digits that leave room for the lines around them.
        let rows = pixels(&shown);
        let across = rows[0].len();
        // A pixel is three columns by one row, as near to square as cells get.
        let scale = [(6, 2), (3, 1), (2, 1)]
            .into_iter()
            .find(|(w, h)| across * w + 4 <= pen.width && 5 * h + 9 <= pen.height && (*h == 1 || pen.height >= 44));
        let clock_height = scale.map_or(1, |(_, h)| 5 * h);
        let top = pen.height.saturating_sub(clock_height + 7) / 2;

        let mut name = vec![Span::styled(st.entry.as_ref().map_or("", |e| e.name.as_str()).to_string(), text)];
        if let Some(p) = &st.pomodoro {
            let round = p.completed % self.ctx.cfg.pomodoro.long_break_every + u32::from(p.phase == Phase::Work);
            name.push(Span::styled(
                format!(" · pomodoro {} of {}", round.max(1), self.ctx.cfg.pomodoro.long_break_every),
                dim,
            ));
        }
        centre(pen, top, &Line::from(name));

        let clock_y = top + 2;
        match scale {
            Some((wide, tall)) => {
                let x = (pen.width - across * wide) / 2;
                for (r, row) in rows.iter().enumerate() {
                    for (c, pixel) in row.chars().enumerate() {
                        if pixel != '1' {
                            continue;
                        }
                        for dy in 0..tall {
                            pen.put(x + c * wide, clock_y + r * tall + dy, &"█".repeat(wide), Theme::fg(colour));
                        }
                    }
                }
            }
            None => centre(pen, clock_y, &Line::styled(shown.clone(), Theme::bold(colour))),
        }

        let below = clock_y + clock_height + 1;
        let key = self.keys.key(Action::Break).to_string();
        let mut spans: Vec<Span> = Vec::new();
        if let Some(p) = due {
            spans.push(Span::styled(format!("+{} over", clock_padded(-p.remaining_seconds)), Theme::bold(t.due)));
            let ask = if p.phase == Phase::Work {
                let long = (p.completed + 1) % self.ctx.cfg.pomodoro.long_break_every == 0;
                format!("  break for {} minutes?  ", self.ctx.cfg.break_ms(long) / 60_000)
            } else {
                "  back to work?  ".to_string()
            };
            spans.push(Span::styled(ask, text));
            spans.push(Span::styled(format!(" {key} "), t.badge(t.due)));
        } else {
            if st.stale {
                spans.push(Span::styled("stale: running a long time  ", Theme::fg(t.stale)));
            } else if st.pomodoro.as_ref().is_some_and(|p| p.phase == Phase::Break) {
                spans.push(Span::styled("on a break  ", dim));
            } else if paused {
                spans.push(Span::styled("paused  ", Theme::fg(t.paused)));
            }
            if let Some(goal) = &st.goal {
                spans.push(Span::styled(format!("goal {}  ", minutes_text(goal.target_seconds / 60)), dim));
                if goal.met {
                    spans.push(Span::styled(format!("{} ✓", "█".repeat(12)), Theme::fg(t.good)));
                } else {
                    let done = filled(goal.done_seconds, goal.target_seconds, 12);
                    spans.push(Span::styled("█".repeat(done), Theme::fg(t.accent)));
                    spans.push(Span::styled("░".repeat(12 - done), Theme::fg(t.border)));
                }
                spans.push(Span::raw("  "));
            }
            spans.push(Span::styled(format!("today {}", clock(st.entry_today_seconds)), dim));
        }
        centre(pen, below, &Line::from(spans));

        // The few keys that do anything here, or the last message.
        let y = pen.height - 1;
        // Only what went wrong is worth the line: "paused" shows in the clock.
        if let Some((message, true)) = &self.message {
            centre(pen, y, &Line::styled(message.clone(), Theme::fg(t.error)));
            return;
        }
        let mut hints = Vec::new();
        if let Some(p) = due {
            hints.push(format!("{key} {}", if p.phase == Phase::Work { "take the break" } else { "back to work" }));
        }
        hints.push(format!("{} {}", self.keys.key(Action::Pause), if paused { "resume" } else { "pause" }));
        hints.push(format!("{} note", self.keys.key(Action::Note)));
        hints.push(format!("{} leave", self.keys.key(Action::Zen)));
        centre(pen, y, &Line::styled(hints.join("  "), dim));
    }

    // Popups.

    fn popups(&self, pen: &mut Pen) -> Option<(usize, usize)> {
        let t = &self.theme;
        let text = t.text();
        let accent = Theme::fg(t.accent);
        let keyed = |key: &str, label: &str| {
            Line::from(vec![Span::styled(format!("{key:<3}"), accent), Span::styled(label.to_string(), text)])
        };
        match &self.mode {
            Mode::Leader => {
                let pomodoro = if self.status.pomodoro.is_some() { "pomodoro off" } else { "pomodoro on" };
                let archived = if self.show_archived { "hide archived" } else { "show archived" };
                let lines = [keyed("s", "sync"), keyed("p", pomodoro), keyed("a", archived), keyed("?", "help")];
                let inner = pen.popup("Menu", 18, lines.len(), true, t);
                for (i, line) in lines.iter().enumerate().take(inner.h) {
                    pen.line(inner.x, inner.y + i, line, inner.w);
                }
            }
            Mode::Help => {
                let rows: Vec<(String, &str)> =
                    ACTIONS.iter().map(|(action, _, _, help)| (self.keys.key(*action).to_string(), *help)).collect();
                let inner = pen.popup("Keys", 62, rows.len(), false, t);
                for (i, (key, help)) in rows.iter().enumerate().take(inner.h) {
                    pen.put(inner.x, inner.y + i, key, accent);
                    pen.put_max(inner.x + 7, inner.y + i, help, text, inner.w.saturating_sub(7));
                }
            }
            Mode::Confirm(question, confirm) => {
                let title = match confirm {
                    Confirm::DeleteEntry(_) => "Delete entry",
                    Confirm::DeleteInterval(_) => "Delete interval",
                };
                let inner = pen.popup(title, cells(question).max(24), 3, false, t);
                pen.put_max(inner.x, inner.y, question, text, inner.w);
                let answers = Line::from(vec![
                    Span::styled("y", accent),
                    Span::styled(" delete  ", text),
                    Span::styled("n", accent),
                    Span::styled(" cancel", text),
                ]);
                pen.line(inner.x, inner.y + 2, &answers, inner.w);
            }
            Mode::Stale => {
                let name = self.status.entry.as_ref().map_or("", |e| e.name.as_str());
                let question = format!("{name} has been running for {}.", clock(self.status.interval_seconds));
                let inner = pen.popup("Forgotten timer?", cells(&question).max(40), 5, false, t);
                pen.put_max(inner.x, inner.y, &question, Theme::fg(t.stale), inner.w);
                let lines =
                    [keyed("k", "keep it running"), keyed("s", "stop now"), keyed("t", "stop at a time you type")];
                for (i, line) in lines.iter().enumerate() {
                    pen.line(inner.x, inner.y + 2 + i, line, inner.w);
                }
            }
            Mode::NotesDir(entry, _) => {
                let dir = snip_core::paths::expand(entry.notes_dir.as_deref().unwrap_or("")).display().to_string();
                let dir = self.ctx.cfg.notes.dirs.get(&entry.slug).cloned().unwrap_or(dir);
                let question = format!("{dir} does not exist.");
                let inner = pen.popup("Notes directory", cells(&question).max(40), 4, false, t);
                pen.put_max(inner.x, inner.y, &question, text, inner.w);
                pen.line(inner.x, inner.y + 2, &keyed("c", "create it"), inner.w);
                pen.line(inner.x, inner.y + 3, &keyed("d", "use the default directory instead"), inner.w);
            }
            Mode::Notes(list) => self.notes(pen, list),
            Mode::EditInterval(form) => return self.edit_form(pen, form),
            _ => {}
        }
        None
    }

    /// The notes of an entry: days on the left, the raw text of the selected
    /// one on the right.
    fn notes(&self, pen: &mut Pen, list: &NoteList) {
        let t = &self.theme;
        let width = pen.width.saturating_sub(8).min(110);
        let height = pen.height.saturating_sub(6).min(30);
        let inner = pen.popup(&format!("Notes · {}", list.entry.name), width, height, false, t);
        let offset = (list.selected + 1).saturating_sub(inner.h);
        for (row, (date, _)) in list.items.iter().enumerate().skip(offset).take(inner.h) {
            let y = inner.y + row - offset;
            let style = if row == list.selected {
                pen.fill(inner.x - 1, y, 13, t.selection);
                t.text().add_modifier(Modifier::BOLD)
            } else {
                t.text()
            };
            pen.put(inner.x, y, &date.to_string(), style);
        }
        if inner.w <= 20 {
            return;
        }
        let preview_x = inner.x + 15;
        for row in 0..inner.h {
            pen.put(preview_x - 2, inner.y + row, "│", Theme::fg(t.border_dim));
        }
        let content =
            list.items.get(list.selected).and_then(|(_, path)| std::fs::read_to_string(path).ok()).unwrap_or_default();
        for (row, line) in content.lines().enumerate().take(inner.h) {
            pen.put_max(preview_x, inner.y + row, &line.replace('\t', "    "), t.text(), inner.w - 15);
        }
    }
}

/// `25:00`, `03:12`: a pomodoro clock keeps both minute digits.
fn clock_padded(seconds: i64) -> String {
    parse::clock(seconds)
}
