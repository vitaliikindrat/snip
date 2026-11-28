//! snip: a personal activity timer. No arguments opens the TUI; every
//! subcommand is non-interactive and exits. Nothing runs in the background.

mod app;
mod cli;
mod editor;
mod syncer;
mod tui;

fn main() {
    std::process::exit(cli::run());
}
