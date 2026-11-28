//! Opening notes in the user's editor, for the CLI and the TUI alike.

use crate::app::App;
use jiff::civil::Date;
use snip_core::{model::Entry, notes, Error, Result};
use std::{path::PathBuf, process::Command};

/// What to do when an entry's linked notes directory does not exist. snip
/// never creates a custom directory without being told to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingDir {
    /// The CLI: an error naming the path (code `notes_dir_missing`).
    Fail,
    Create,
    UseDefault,
}

pub struct Note {
    pub path: PathBuf,
    pub template: String,
}

/// Where the note for an entry and day is, without touching the disk.
pub fn locate(app: &App, entry: &Entry, date: Date) -> (notes::NoteDir, PathBuf) {
    let dir = notes::dir_for(entry, &app.cfg, &app.data_dir);
    let path = notes::path_for(&dir.dir, date, &app.cfg);
    (dir, path)
}

/// Makes sure the note file exists, starting it from the template.
pub fn prepare(app: &App, entry: &Entry, date: Date, missing: MissingDir) -> Result<Note> {
    let (mut dir, _) = locate(app, entry, date);
    if dir.custom && !dir.dir.is_dir() {
        match missing {
            MissingDir::Fail => {
                return Err(Error::user(
                    "notes_dir_missing",
                    format!("the notes directory {} does not exist", dir.dir.display()),
                ))
            }
            MissingDir::Create => {}
            MissingDir::UseDefault => {
                dir = notes::NoteDir { dir: app.data_dir.join("notes").join(&entry.slug), custom: false };
            }
        }
    }
    std::fs::create_dir_all(&dir.dir)?;
    let path = notes::path_for(&dir.dir, date, &app.cfg);
    let template = notes::template(&app.cfg, entry, date);
    notes::prepare(&path, &template)?;
    Ok(Note { path, template })
}

/// `editor` in config, then `$VISUAL`, then `$EDITOR`, then `vi`.
pub fn command(app: &App) -> String {
    let from_env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    Some(app.cfg.editor.clone())
        .filter(|e| !e.trim().is_empty())
        .or_else(|| from_env("VISUAL"))
        .or_else(|| from_env("EDITOR"))
        .unwrap_or_else(|| "vi".to_string())
}

/// Runs the editor on the note and waits for it. A note left equal to the
/// template is deleted. Returns whether the note was kept.
pub fn edit(app: &App, note: &Note) -> Result<bool> {
    let editor = command(app);
    // Through the shell, so an editor setting with arguments works.
    let status = Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("snip-editor")
        .arg(&note.path)
        .status()
        .map_err(|e| Error::user("editor", format!("cannot run the editor {editor:?}: {e}")))?;
    let kept = notes::finish(&note.path, &note.template)?;
    if !status.success() {
        return Err(Error::user("editor", format!("the editor {editor:?} exited with {status}")));
    }
    Ok(kept)
}
