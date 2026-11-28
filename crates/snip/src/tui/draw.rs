//! Drawing. Everything is laid out by hand on the buffer, so the columns
//! line up and each view can decide what to drop when the terminal is small.

use super::{
    keys::{Action, ACTIONS},
    state::{tag_text, Confirm, HistRow, Mode, NoteList, Tui, View},
    theme::Theme,
};
use jiff::civil::Date;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Widget},
    Frame,
};
use snip_core::{
    cal,
    model::{Origin, Period, Phase},
    parse,
    stats::{self, GoalProgress, Range, Stats},
    timer::TimerState,
};

/// Below this the detail pane goes; well below it, only the status line is left.
const MIN_WIDTH: usize = 60;
const MIN_HEIGHT: usize = 16;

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

    /// Writes text so that it ends just before column `end`.
    fn right(&mut self, end: usize, y: usize, text: &str, style: Style) {
        let width = cells(text);
        if end >= width {
            self.put(end - width, y, text, style);
        }
    }

    fn line(&mut self, x: usize, y: usize, line: &Line, max: usize) {
        if y < self.height && x < self.width {
            self.buf.set_line(x as u16, y as u16, line, max.min(self.width - x) as u16);
        }
    }

    /// A cleared, bordered box in the middle of the screen (or anchored to
    /// the bottom right). Returns the inner origin and size.
    fn popup(
        &mut self,
        title: &str,
        width: usize,
        height: usize,
        corner: bool,
        theme: &Theme,
    ) -> (usize, usize, usize, usize) {
        let w = (width + 4).min(self.width);
        let h = (height + 2).min(self.height.saturating_sub(2).max(1));
        let (x, y) = if corner {
            (self.width - w, self.height.saturating_sub(h + 2))
        } else {
            ((self.width - w) / 2, self.height.saturating_sub(h) / 2)
        };
        let rect = Rect::new(x as u16, y as u16, w as u16, h as u16);
        Clear.render(rect, self.buf);
        Block::bordered().title(format!(" {title} ")).border_style(Theme::fg(theme.accent)).render(rect, self.buf);
        (x + 2, y + 1, w.saturating_sub(4), h.saturating_sub(2))
    }
}

/// `▰▰▰▱▱`: progress in a fixed number of cells.
fn meter(done: i64, target: i64, width: usize) -> String {
    let filled = if target <= 0 { 0 } else { ((done.max(0) as usize * width) / target as usize).min(width) };
    format!("{}{}", "▰".repeat(filled), "▱".repeat(width - filled))
}

fn bar(value: i64, largest: i64, width: usize) -> String {
    if value <= 0 || largest <= 0 {
        return String::new();
    }
    "█".repeat(((value as usize * width) / largest as usize).clamp(1, width))
}

fn goal_text(goal: &GoalProgress) -> String {
    format!(
        "{} of {} {}",
        parse::human(goal.done_seconds),
        parse::human(goal.target_seconds),
        if goal.period == Period::Week { "this week" } else { "today" }
    )
}

fn day_text(date: Date) -> String {
    date.strftime("%a %d %b").to_string()
}

const DIGITS: [[&str; 5]; 11] = [
    ["###", "# #", "# #", "# #", "###"],
    ["  #", "  #", "  #", "  #", "  #"],
    ["###", "  #", "###", "#  ", "###"],
    ["###", "  #", "###", "  #", "###"],
    ["# #", "# #", "###", "  #", "  #"],
    ["###", "#  ", "###", "  #", "###"],
    ["###", "#  ", "###", "# #", "###"],
    ["###", "  #", "  #", "  #", "  #"],
    ["###", "# #", "###", "# #", "###"],
    ["###", "# #", "###", "  #", "###"],
    [" ", "#", " ", "#", " "],
];

/// The five rows of a clock in block digits, two cells per pixel.
fn big(clock: &str) -> Vec<String> {
    (0..5)
        .map(|row| {
            let glyphs: Vec<String> = clock
                .chars()
                .filter_map(|c| match c {
                    '0'..='9' => Some(DIGITS[c as usize - '0' as usize][row]),
                    ':' => Some(DIGITS[10][row]),
                    _ => None,
                })
                .map(|pixels| pixels.chars().map(|p| if p == '#' { "██" } else { "  " }).collect())
                .collect();
            glyphs.join("  ")
        })
        .collect()
}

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
            self.status_line(&mut pen, 0);
            if height > 1 {
                cursor = self.bottom_line(&mut pen, 1);
            }
        } else {
            if self.zen {
                self.zen(&mut pen);
            } else {
                self.header(&mut pen);
                let body = (2, height - 2);
                match self.view {
                    View::Home => self.home(&mut pen, body),
                    View::History => self.history(&mut pen, body),
                    View::Stats => self.stats(&mut pen, body),
                }
                self.status_line(&mut pen, height - 2);
            }
            cursor = self.bottom_line(&mut pen, height - 1);
            self.popups(&mut pen);
        }
        if let Some((x, y)) = cursor {
            frame.set_cursor_position((x as u16, y as u16));
        }
    }

    fn header(&self, pen: &mut Pen) {
        let mut x = pen.put(1, 0, "snip", Theme::bold(self.theme.accent)) + 3;
        for (view, name) in [(View::Home, "Home"), (View::History, "History"), (View::Stats, "Stats")] {
            let style = if view == self.view {
                Theme::bold(self.theme.accent).add_modifier(Modifier::UNDERLINED)
            } else {
                self.theme.dim()
            };
            x = pen.put(x, 0, name, style) + 2;
        }
        if !self.filter.is_empty() && self.view != View::Stats {
            x = pen.put(x + 1, 0, &format!("/{}", self.filter), Theme::fg(self.theme.accent));
        }
        if self.show_archived && self.view == View::Home {
            pen.put(x + 2, 0, "+archived", self.theme.dim());
        }
        let today = day_text(self.ctx.cal().date_of(self.ctx.now));
        pen.right(pen.width.saturating_sub(1), 0, &today, self.theme.dim());
    }

    /// The running timer, today's total, goal, pomodoro, and the sync result.
    fn status_line(&self, pen: &mut Pen, y: usize) {
        let st = &self.status;
        let colour = self.state_colour();
        let clock = parse::clock(st.session_seconds);
        let mut spans: Vec<Span> = Vec::new();
        match (&st.state, &st.entry) {
            (TimerState::Running, Some(entry)) => {
                spans.push(Span::styled(format!("▶ {}  {clock}", entry.name), Theme::bold(colour)));
            }
            (TimerState::Paused, Some(entry)) => {
                spans.push(Span::styled(format!("‖ {}  {clock}", entry.name), Theme::fg(colour)));
            }
            _ => spans.push(Span::styled("■ idle", self.theme.dim())),
        }
        if st.stale {
            spans.push(Span::styled("  stale", Theme::bold(self.theme.stale)));
        }
        spans.push(Span::styled(format!("   today {}", parse::human(st.today_seconds)), Theme::plain()));
        if let Some(goal) = &st.goal {
            let done = if goal.met { " ✓" } else { "" };
            spans.push(Span::styled(
                format!("   goal {}/{}{done}", parse::human(goal.done_seconds), parse::human(goal.target_seconds)),
                if goal.met { Theme::fg(self.theme.running) } else { Theme::plain() },
            ));
        }
        if let Some(p) = &st.pomodoro {
            let phase = if p.phase == Phase::Break { "break" } else { "work" };
            spans.push(if p.due {
                let ask = if p.phase == Phase::Work { "break?" } else { "back to work?" };
                Span::styled(format!("   {ask} press {}", self.keys.key(Action::Break)), Theme::bold(self.theme.due))
            } else {
                Span::styled(format!("   {phase} {}", parse::clock(p.remaining_seconds)), Theme::plain())
            });
        }
        let label = if self.syncing { Some("syncing…".to_string()) } else { self.sync_label.clone() };
        let reserved = label.as_ref().map_or(0, |l| cells(l) + 2);
        pen.line(1, y, &Line::from(spans), pen.width.saturating_sub(2 + reserved));
        if let Some(label) = label {
            let style = if label == "synced" || label.starts_with("synced") || self.syncing {
                self.theme.dim()
            } else {
                Theme::fg(self.theme.paused)
            };
            pen.right(pen.width.saturating_sub(1), y, &label, style);
        }
    }

    /// The input field, the last message, or a hint. Returns where the
    /// terminal cursor belongs when a field is open.
    fn bottom_line(&self, pen: &mut Pen, y: usize) -> Option<(usize, usize)> {
        match &self.mode {
            Mode::Input(input) => {
                let x = pen.put(1, y, &input.label, Theme::fg(self.theme.accent));
                // Keep the end of a long text in view.
                let room = pen.width.saturating_sub(x + 2);
                let mut shown = input.text.as_str();
                while cells(shown) > room {
                    let mut chars = shown.chars();
                    chars.next();
                    shown = chars.as_str();
                }
                let end = pen.put(x, y, shown, Theme::plain());
                return Some((end.min(pen.width - 1), y));
            }
            Mode::Goto => {
                pen.put(1, y, "g", Theme::bold(self.theme.accent));
                pen.put(4, y, "t home  h history  s stats  g top  e end", self.theme.dim());
            }
            _ => match &self.message {
                Some((text, is_error)) => {
                    let style = if *is_error { Theme::fg(self.theme.error) } else { Theme::plain() };
                    pen.put_max(1, y, text, style, pen.width.saturating_sub(2));
                }
                None => {
                    let key = |a: Action| self.keys.key(a);
                    let hint = if self.zen {
                        format!(
                            "{} pause  {} break  {} note  {} leave",
                            key(Action::Pause),
                            key(Action::Break),
                            key(Action::Note),
                            key(Action::Zen)
                        )
                    } else {
                        match self.view {
                            View::Home => format!(
                                "{} start  {} pause  {} stop  {} add  {} zen  {} menu  {} quit",
                                key(Action::Start),
                                key(Action::Pause),
                                key(Action::Stop),
                                key(Action::Add),
                                key(Action::Zen),
                                key(Action::Leader),
                                key(Action::Quit)
                            ),
                            View::History => format!(
                                "{} add  {} edit  {} delete  {} sessions  {} filter  {} undo",
                                key(Action::Add),
                                key(Action::Edit),
                                key(Action::Delete),
                                key(Action::Sessions),
                                key(Action::Filter),
                                key(Action::Undo)
                            ),
                            View::Stats => format!(
                                "{}{}{}{} day  {} scope  1-5 range",
                                key(Action::Left),
                                key(Action::Down),
                                key(Action::Up),
                                key(Action::Right),
                                key(Action::Scope)
                            ),
                        }
                    };
                    pen.put_max(1, y, &hint, self.theme.dim(), pen.width.saturating_sub(2));
                }
            },
        }
        None
    }

    // Home.

    fn home(&self, pen: &mut Pen, (top, bottom): (usize, usize)) {
        let detail = pen.width >= MIN_WIDTH && pen.height >= MIN_HEIGHT;
        let list_width = if detail { (pen.width * 55 / 100).max(34) } else { pen.width };
        let dim = self.theme.dim();
        if self.home.is_empty() {
            let text = if self.summaries.is_empty() {
                format!("No entries yet. Press {} to add one.", self.keys.key(Action::Add))
            } else {
                "No entry matches.".to_string()
            };
            pen.put(3, top + 1, &text, dim);
            return;
        }
        let today_end = list_width.saturating_sub(10);
        pen.put(3, top, "entry", dim);
        pen.right(today_end, top, "today", dim);
        pen.put(today_end + 2, top, "goal", dim);

        let rows = bottom.saturating_sub(top + 1);
        let offset = (self.home_selected + 1).saturating_sub(rows);
        let current = self.status.entry.as_ref().map(|e| e.id.as_str());
        for (row, &index) in self.home.iter().enumerate().skip(offset).take(rows) {
            let entry = &self.summaries[index];
            let y = top + 1 + row - offset;
            let selected = row == self.home_selected;
            let is_current = current == Some(entry.id.as_str());
            if selected {
                pen.put(0, y, "▌", Theme::fg(self.theme.accent));
            }
            let mut style = Theme::plain();
            if is_current {
                let glyph = if self.status.state == TimerState::Running { "▶" } else { "‖" };
                pen.put(1, y, glyph, Theme::fg(self.state_colour()));
                style = Theme::fg(self.state_colour());
            } else if entry.archived {
                style = dim;
            }
            if selected {
                style = style.add_modifier(Modifier::BOLD);
            }
            let name_room = today_end.saturating_sub(12);
            let mut x = pen.put_max(3, y, &entry.name, style, name_room);
            if entry.archived {
                x = pen.put_max(x + 1, y, "(archived)", dim, name_room.saturating_sub(x - 2));
            }
            if !entry.tags.is_empty() && x + 2 < 3 + name_room {
                pen.put_max(x + 2, y, &tag_text(&entry.tags), dim, 3 + name_room - x - 2);
            }
            let today = if entry.today_seconds > 0 { parse::human(entry.today_seconds) } else { "·".into() };
            pen.right(today_end, y, &today, if entry.today_seconds > 0 { Theme::plain() } else { dim });
            if let Some(goal) = &entry.goal {
                let colour = if goal.met { self.theme.running } else { self.theme.accent };
                let end =
                    pen.put(today_end + 2, y, &meter(goal.done_seconds, goal.target_seconds, 5), Theme::fg(colour));
                if goal.met {
                    pen.put(end + 1, y, "✓", Theme::fg(colour));
                }
            }
        }
        if detail {
            for y in top..bottom {
                pen.put(list_width, y, "│", dim);
            }
            self.detail(pen, list_width + 2, top, bottom);
        }
    }

    fn detail(&self, pen: &mut Pen, x: usize, top: usize, bottom: usize) {
        let Some(entry) = self.selected() else { return };
        let dim = self.theme.dim();
        let room = pen.width.saturating_sub(x + 1);
        let mut lines: Vec<Line> = vec![Line::styled(entry.name.clone(), Theme::bold(self.theme.accent))];
        let mut sub = tag_text(&entry.tags);
        if entry.archived {
            sub = format!("{sub} archived").trim().to_string();
        }
        lines.push(Line::styled(sub, dim));
        lines.push(Line::default());
        let field =
            |label: &str, value: String| Line::from(vec![Span::styled(format!("{label:<8}"), dim), Span::raw(value)]);
        lines.push(field("today", parse::human(entry.today_seconds)));
        lines.push(field("week", parse::human(entry.week_seconds)));
        lines.push(field("total", parse::human(entry.total_seconds)));
        let days = |n: u32| if n == 1 { "1 day".to_string() } else { format!("{n} days") };
        lines.push(field("streak", format!("{} (longest {})", days(entry.streak.current), days(entry.streak.longest))));
        if let Some(goal) = &entry.goal {
            let colour = if goal.met { self.theme.running } else { self.theme.accent };
            lines.push(Line::from(vec![
                Span::styled(format!("{:<8}", "goal"), dim),
                Span::styled(meter(goal.done_seconds, goal.target_seconds, 10), Theme::fg(colour)),
                Span::raw(format!(" {}", goal_text(goal))),
            ]));
            if let Some(streak) = goal.streak.filter(|&s| s > 0) {
                lines.push(field("", format!("goal streak {streak}")));
            }
        }
        if let Some(dir) = &entry.notes_dir {
            lines.push(field("notes", dir.clone()));
        }
        lines.push(Line::default());
        lines.push(Line::styled("recent sessions", dim));
        let own: Vec<_> = self.data.intervals.iter().filter(|i| i.entry_id == entry.id).cloned().collect();
        let sessions = stats::sessions(&own, self.ctx.cfg.session_gap_ms(), self.ctx.now);
        if sessions.is_empty() {
            lines.push(Line::styled("none yet", dim));
        }
        for session in sessions.iter().rev() {
            let tz = &self.ctx.tz;
            let end = if session.running { "now  ".to_string() } else { parse::local(session.end, tz, "%H:%M") };
            lines.push(Line::from(vec![
                Span::raw(format!(
                    "{}  {}–{end}",
                    parse::local(session.start, tz, "%a %d %b"),
                    parse::local(session.start, tz, "%H:%M")
                )),
                Span::raw(format!("  {:>7}", parse::human(session.seconds))),
            ]));
        }
        for (i, line) in lines.iter().enumerate().take(bottom.saturating_sub(top)) {
            pen.line(x, top + i, line, room);
        }
    }

    // History.

    fn history(&self, pen: &mut Pen, (top, bottom): (usize, usize)) {
        let dim = self.theme.dim();
        let tz = &self.ctx.tz;
        let kind = if self.history_sessions { "sessions" } else { "intervals" };
        pen.put(3, top, &format!("{kind}, newest first"), dim);
        if self.history.is_empty() {
            pen.put(3, top + 2, "Nothing tracked yet.", dim);
            return;
        }
        let rows = bottom.saturating_sub(top + 1);
        let offset = (self.history_selected + 1).saturating_sub(rows);
        for (row, item) in self.history.iter().enumerate().skip(offset).take(rows) {
            let y = top + 1 + row - offset;
            let selected = row == self.history_selected;
            if selected {
                pen.put(0, y, "▌", Theme::fg(self.theme.accent));
            }
            let (entry_id, start, end, seconds, running) = match item {
                HistRow::Interval { interval, .. } => (
                    &interval.entry_id,
                    interval.start,
                    interval.end_or(self.ctx.now),
                    interval.millis(self.ctx.now) / 1000,
                    interval.end.is_none(),
                ),
                HistRow::Session(s) => (&s.entry_id, s.start, s.end, s.seconds, s.running),
            };
            let colour = if running { Theme::fg(self.theme.running) } else { Theme::plain() };
            let style = if selected { colour.add_modifier(Modifier::BOLD) } else { colour };
            let end_text = if running { "now  ".to_string() } else { parse::local(end, tz, "%H:%M") };
            let when =
                format!("{}  {}–{end_text}", parse::local(start, tz, "%a %d %b"), parse::local(start, tz, "%H:%M"));
            pen.put(3, y, &when, style);
            pen.right(36, y, &parse::human(seconds), style);
            let name = self.data.entry(entry_id).map_or("?", |e| e.name.as_str());
            let mut x = pen.put_max(38, y, name, style, pen.width.saturating_sub(38 + 2));
            match item {
                HistRow::Interval { interval, conflict } => {
                    if interval.origin != Origin::Timer {
                        x = pen.put(x + 2, y, interval.origin.as_str(), dim);
                    }
                    if *conflict {
                        pen.put(x + 2, y, "overlaps", Theme::fg(self.theme.stale));
                    }
                }
                HistRow::Session(s) if s.intervals > 1 => {
                    pen.put(x + 2, y, &format!("{} intervals", s.intervals), dim);
                }
                HistRow::Session(_) => {}
            }
        }
    }

    // Stats.

    fn stats(&self, pen: &mut Pen, (top, bottom): (usize, usize)) {
        let (Some(year), Some(ranged)) = (&self.year, &self.ranged) else { return };
        let dim = self.theme.dim();
        let accent = Theme::bold(self.theme.accent);
        let cal = self.ctx.cal();
        let today = cal.date_of(self.ctx.now);

        // Scope and range.
        let mut x = pen.put(3, top, "scope ", dim);
        x = pen.put_max(x, top, &self.scopes[self.scope_selected].1, accent, 30);
        x = pen.put(x + 3, top, "range ", dim);
        for range in Range::ALL {
            let style = if range == self.range { accent } else { dim };
            x = pen.put(x, top, range.name(), style) + 1;
        }

        // The heatmap: 53 weeks by 7 days, the current week last.
        let grid = self.grid_start();
        let level_of = |date: Date| year.days.iter().find(|d| d.day == date);
        let map_x = 7;
        let map_y = top + 3;
        let mut label_end = 0;
        for column in 0..53 {
            let first = cal::add_days(grid, column * 7);
            let month_starts = (0..7).any(|r| cal::add_days(first, r).day() == 1);
            let cx = map_x + column as usize;
            if month_starts && cx >= label_end {
                let month = cal::add_days(first, 6).strftime("%b").to_string();
                label_end = pen.put(cx, top + 2, &month, dim) + 1;
            }
            for row in 0..7 {
                let date = cal::add_days(first, row);
                if date > today {
                    continue;
                }
                let day = level_of(date);
                let level = day.map_or(0, |d| d.level);
                let glyph = ["·", "░", "▒", "▓", "█"][level as usize];
                let mut style = if level == 0 { dim } else { Theme::fg(self.theme.heat) };
                if date == self.cursor {
                    style = Theme::bold(self.theme.accent).add_modifier(Modifier::REVERSED);
                }
                pen.put(cx, map_y + row as usize, glyph, style);
            }
        }
        for row in 0..7 {
            let name = cal::add_days(grid, row).strftime("%a").to_string();
            pen.put(3, map_y + row as usize, &name, dim);
        }

        // Beside the map: the selected day.
        let side = map_x + 53 + 3;
        let selected = level_of(self.cursor);
        let day_line = format!("{} · {}", day_text(self.cursor), parse::human(selected.map_or(0, |d| d.seconds)));
        if pen.width >= side + 20 {
            pen.put_max(side, top + 2, &day_line, accent, pen.width - side - 1);
            if self.day_sessions.is_empty() {
                pen.put(side, map_y, "nothing tracked", dim);
            }
            for (i, session) in self.day_sessions.iter().enumerate().take(7) {
                let name = self.data.entry(&session.entry_id).map_or("?", |e| e.name.as_str());
                let text = format!(
                    "{} {:>7}  {name}",
                    parse::local(session.start, &self.ctx.tz, "%H:%M"),
                    parse::human(session.seconds)
                );
                pen.put_max(side, map_y + i, &text, Theme::plain(), pen.width - side - 1);
            }
        } else {
            pen.put_max(3, map_y + 7, &day_line, accent, pen.width.saturating_sub(4));
        }

        // Numbers for the chosen range.
        let mut y = map_y + 9;
        let t = &ranged.totals;
        let pairs = |items: &[(&str, String)]| -> Line<'static> {
            let mut spans = Vec::new();
            for (label, value) in items {
                spans.push(Span::styled(format!("{label} "), dim));
                spans.push(Span::raw(format!("{value}   ")));
            }
            Line::from(spans)
        };
        let room = pen.width.saturating_sub(4);
        let lines = [
            pairs(&[
                ("today", parse::human(t.today_seconds)),
                ("week", parse::human(t.week_seconds)),
                ("30 days", parse::human(t.last_30_days_seconds)),
                ("all time", parse::human(t.all_time_seconds)),
            ]),
            pairs(&[
                ("per active day", parse::human(t.average_per_active_day_seconds)),
                ("sessions", t.sessions.to_string()),
                ("longest", parse::human(t.longest_session_seconds)),
            ]),
            pairs(&[
                ("streak", format!("{} days", ranged.streak.current)),
                ("longest", format!("{} days", ranged.streak.longest)),
                ("active days", t.active_days.to_string()),
            ]),
        ];
        for line in &lines {
            if y < bottom {
                pen.line(3, y, line, room);
            }
            y += 1;
        }
        if let (Some(goal), true) = (&ranged.goal, y < bottom) {
            let colour = if goal.met { self.theme.running } else { self.theme.accent };
            let x = pen.put(3, y, "goal ", dim);
            let x = pen.put(x, y, &meter(goal.done_seconds, goal.target_seconds, 20), Theme::fg(colour));
            let streak = goal.streak.unwrap_or(0);
            let unit = if goal.period == Period::Week { "weeks" } else { "days" };
            pen.put_max(x + 1, y, &format!("{}   streak {streak} {unit}", goal_text(goal)), Theme::plain(), room);
            y += 1;
        }
        y += 1;

        // Breakdown bars on the left, the weekday distribution on the right.
        let (left, right) = self.breakdown(ranged);
        let split = if pen.width >= 84 { pen.width / 2 } else { pen.width };
        let heat = Theme::fg(self.theme.heat);
        let draw_bars = |pen: &mut Pen, x: usize, room: usize, title: &str, rows: &[(String, i64)], y: usize| {
            if y >= bottom || rows.is_empty() {
                return;
            }
            pen.put(x, y, title, dim);
            let label = rows.iter().map(|r| cells(&r.0)).max().unwrap_or(0).min(room / 2).max(3);
            let largest = rows.iter().map(|r| r.1).max().unwrap_or(0);
            let bar_room = room.saturating_sub(label + 12).clamp(4, 28);
            for (i, (name, seconds)) in rows.iter().enumerate() {
                let y = y + 1 + i;
                if y >= bottom {
                    break;
                }
                pen.put_max(x, y, name, Theme::plain(), label);
                pen.put(x + label + 1, y, &bar(*seconds, largest, bar_room), heat);
                pen.right(x + label + 1 + bar_room + 9, y, &parse::human(*seconds), dim);
            }
        };
        let left_title =
            if matches!(self.scopes[self.scope_selected].0, stats::Scope::All) { "by entry" } else { "entries" };
        draw_bars(pen, 3, split.saturating_sub(5), left_title, &left, y);
        if split < pen.width {
            draw_bars(pen, split + 1, pen.width - split - 3, "by weekday", &right, y);
        }
    }

    fn breakdown(&self, ranged: &Stats) -> (Vec<(String, i64)>, Vec<(String, i64)>) {
        let entries = ranged.by_entry.iter().take(7).map(|e| (e.name.clone(), e.seconds)).collect();
        let weekdays = ranged.by_weekday.iter().map(|w| (w.weekday.to_string(), w.seconds)).collect();
        (entries, weekdays)
    }

    // Zen.

    fn zen(&self, pen: &mut Pen) {
        let st = &self.status;
        let colour = self.state_colour();
        let paused = st.state != TimerState::Running;
        let due = st.pomodoro.as_ref().filter(|p| p.due);
        let clock = match &st.pomodoro {
            // A phase that is over shows its full length; the overrun is below.
            Some(p) if p.due => parse::clock(p.length_seconds),
            Some(p) => parse::clock(p.remaining_seconds),
            None => parse::clock(st.session_seconds),
        };
        let mut style = Theme::fg(colour);
        if paused && due.is_none() {
            style = style.add_modifier(Modifier::DIM);
        }
        let rows = big(&clock);
        let clock_width = cells(&rows[0]);
        let centre = |pen: &mut Pen, y: usize, text: &str, style: Style| {
            let width = cells(text).min(pen.width);
            pen.put_max((pen.width - width) / 2, y, text, style, pen.width);
        };
        let top = pen.height.saturating_sub(11) / 2;
        let name = st.entry.as_ref().map_or("", |e| e.name.as_str());
        centre(pen, top, name, Theme::bold(Color::Reset));
        if clock_width + 2 <= pen.width {
            for (i, row) in rows.iter().enumerate() {
                centre(pen, top + 2 + i, row, style);
            }
        } else {
            centre(pen, top + 4, &clock, style.add_modifier(Modifier::BOLD));
        }
        let key = self.keys.key(Action::Break);
        let line = match (&st.pomodoro, &st.goal) {
            (Some(p), _) if p.due => {
                let ask = if p.phase == Phase::Work { "break?" } else { "back to work?" };
                format!("+{}  {ask} press {key}", parse::clock(-p.remaining_seconds))
            }
            (Some(p), _) => {
                let phase = if p.phase == Phase::Break { "break" } else { "work" };
                format!("{phase} · pomodoro {}", p.completed + u32::from(p.phase == Phase::Work))
            }
            (None, Some(goal)) => format!("goal {}{}", goal_text(goal), if goal.met { " ✓" } else { "" }),
            (None, None) => format!("today {}", parse::human(st.entry_today_seconds)),
        };
        let line_style = if due.is_some() { Theme::bold(self.theme.due) } else { self.theme.dim() };
        centre(pen, top + 8, &line, line_style);
        if st.stale {
            centre(pen, top + 9, "stale: running a long time", Theme::fg(self.theme.stale));
        } else if paused && due.is_none() && st.pomodoro.as_ref().is_none_or(|p| p.phase == Phase::Work) {
            centre(pen, top + 9, "paused", Theme::fg(self.theme.paused));
        }
    }

    // Popups.

    fn popups(&self, pen: &mut Pen) {
        let accent = Theme::bold(self.theme.accent);
        let keyed = |key: &str, text: &str| {
            Line::from(vec![Span::styled(format!("{key:<3}"), accent), Span::raw(text.to_string())])
        };
        match &self.mode {
            Mode::Leader => {
                let pomodoro = if self.status.pomodoro.is_some() { "pomodoro off" } else { "pomodoro on" };
                let archived = if self.show_archived { "hide archived" } else { "show archived" };
                let lines = [keyed("s", "sync"), keyed("p", pomodoro), keyed("a", archived), keyed("?", "help")];
                let (x, y, w, _) = pen.popup("menu", 18, lines.len(), true, &self.theme);
                for (i, line) in lines.iter().enumerate() {
                    pen.line(x, y + i, line, w);
                }
            }
            Mode::Help => {
                let rows: Vec<(String, &str)> =
                    ACTIONS.iter().map(|(action, _, _, help)| (self.keys.key(*action).to_string(), *help)).collect();
                let (x, y, w, h) = pen.popup("keys", 62, rows.len(), false, &self.theme);
                for (i, (key, help)) in rows.iter().enumerate().take(h) {
                    pen.put(x, y + i, key, accent);
                    pen.put_max(x + 7, y + i, help, Theme::plain(), w.saturating_sub(7));
                }
            }
            Mode::Confirm(question, confirm) => {
                let title = match confirm {
                    Confirm::DeleteEntry(_) => "delete entry",
                    Confirm::DeleteInterval(_) => "delete interval",
                };
                let (x, y, w, _) = pen.popup(title, cells(question).max(24), 3, false, &self.theme);
                pen.put_max(x, y, question, Theme::plain(), w);
                pen.line(
                    x,
                    y + 2,
                    &Line::from(vec![
                        Span::styled("y", accent),
                        Span::raw(" delete   "),
                        Span::styled("n", accent),
                        Span::raw(" cancel"),
                    ]),
                    w,
                );
            }
            Mode::Stale => {
                let length = parse::human(self.status.interval_seconds);
                let name = self.status.entry.as_ref().map_or("", |e| e.name.as_str());
                let question = format!("{name} has been running for {length}.");
                let (x, y, w, _) = pen.popup("forgotten timer?", cells(&question).max(40), 5, false, &self.theme);
                pen.put_max(x, y, &question, Theme::fg(self.theme.stale), w);
                let lines =
                    [keyed("k", "keep it running"), keyed("s", "stop now"), keyed("t", "stop at a time you type")];
                for (i, line) in lines.iter().enumerate() {
                    pen.line(x, y + 2 + i, line, w);
                }
            }
            Mode::NotesDir(entry, _) => {
                let dir = snip_core::paths::expand(entry.notes_dir.as_deref().unwrap_or("")).display().to_string();
                let dir = self.ctx.cfg.notes.dirs.get(&entry.slug).cloned().unwrap_or(dir);
                let question = format!("{dir} does not exist.");
                let (x, y, w, _) = pen.popup("notes directory", cells(&question).max(40), 4, false, &self.theme);
                pen.put_max(x, y, &question, Theme::plain(), w);
                pen.line(x, y + 2, &keyed("c", "create it"), w);
                pen.line(x, y + 3, &keyed("d", "use the default directory instead"), w);
            }
            Mode::Notes(list) => self.notes(pen, list),
            _ => {}
        }
    }

    /// The notes of an entry: days on the left, the raw text of the selected
    /// one on the right.
    fn notes(&self, pen: &mut Pen, list: &NoteList) {
        let width = pen.width.saturating_sub(8).min(110);
        let height = pen.height.saturating_sub(6).min(30);
        let title = format!("notes · {}", list.entry.name);
        let (x, y, w, h) = pen.popup(&title, width, height, false, &self.theme);
        let offset = (list.selected + 1).saturating_sub(h);
        for (row, (date, _)) in list.items.iter().enumerate().skip(offset).take(h) {
            let selected = row == list.selected;
            let style = if selected { Theme::bold(self.theme.accent) } else { Theme::plain() };
            pen.put(x, y + row - offset, if selected { "▌" } else { " " }, style);
            pen.put(x + 2, y + row - offset, &date.to_string(), style);
        }
        let preview_x = x + 15;
        if w <= 20 {
            return;
        }
        for row in 0..h {
            pen.put(preview_x - 2, y + row, "│", self.theme.dim());
        }
        let text =
            list.items.get(list.selected).and_then(|(_, path)| std::fs::read_to_string(path).ok()).unwrap_or_default();
        for (row, line) in text.lines().enumerate().take(h) {
            pen.put_max(preview_x, y + row, &line.replace('\t', "    "), Theme::plain(), w - 15);
        }
    }
}
