//! The TUI: modal in the Helix style, drawn with ratatui. The state and its
//! rules are in `state`, drawing in `draw`; this file owns the terminal and
//! the event loop.

mod draw;
mod keys;
mod state;
#[cfg(test)]
mod tests;
mod theme;

use crate::{app::App, editor, syncer};
use crossterm::event::{self, Event};
use snip_core::{sync::Outcome, Result};
use state::Tui;
use std::{
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

const SYNC_EVERY: Duration = Duration::from_secs(5 * 60);

pub fn run(app: &App) -> Result<()> {
    let mut tui = Tui::new(app)?;
    // `init` also installs a panic hook that restores the terminal.
    let mut terminal = ratatui::try_init()?;
    let (sync_tx, sync_rx) = mpsc::channel::<Result<Outcome>>();
    let mut body = || -> Result<()> {
        tui.want_sync = syncer::configured(app);
        let mut last_sync = Instant::now();
        let mut last_tick = Instant::now();
        let mut dirty = true;
        while !tui.quit {
            if tui.want_sync || (syncer::configured(app) && last_sync.elapsed() >= SYNC_EVERY) {
                tui.want_sync = false;
                last_sync = Instant::now();
                if !tui.syncing {
                    tui.syncing = true;
                    dirty = true;
                    let done = sync_tx.clone();
                    // On its own thread with its own connection: input never waits for the network.
                    // Detached, so quitting never waits for a request in flight.
                    let app = app.clone();
                    std::thread::spawn(move || {
                        let _ = done.send(syncer::sync(&app, false));
                    });
                }
            }
            if let Ok(outcome) = sync_rx.try_recv() {
                tui.sync_done(app, outcome);
                dirty = true;
            }
            if let Some(note) = tui.pending_edit.take() {
                // The editor gets the real screen; the timer is unaffected.
                ratatui::restore();
                let edited = editor::edit(app, &note);
                terminal = ratatui::try_init()?;
                terminal.clear()?;
                tui.edit_done(app, edited);
                dirty = true;
            }
            if let Some(text) = tui.pending_notify.take() {
                let _ = Command::new("notify-send")
                    .args(["--app-name", "snip", "snip", &text])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
            if dirty {
                terminal.draw(|frame| tui.draw(frame))?;
                dirty = false;
            }
            // Wake for input, or once a second for the clock and for changes
            // made by another snip.
            let wait = Duration::from_secs(1).saturating_sub(last_tick.elapsed());
            if event::poll(wait.min(Duration::from_millis(250)))? {
                match event::read()? {
                    Event::Key(key) => {
                        tui.handle_key(app, key);
                        dirty = true;
                    }
                    Event::Resize(..) => dirty = true,
                    _ => {}
                }
            }
            if last_tick.elapsed() >= Duration::from_secs(1) {
                last_tick = Instant::now();
                dirty |= tui.tick(app);
            }
        }
        ratatui::restore();
        if let Some(line) = tui.farewell() {
            println!("{line}");
        }
        Ok(())
    };
    let result = body();
    if result.is_err() {
        ratatui::restore();
    }
    result?;
    // Sync on quit without making the quit wait for the network.
    syncer::spawn_detached(app);
    Ok(())
}
