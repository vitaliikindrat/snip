//! Notes: one plain file per entry per logical day. snip creates and opens
//! them; it never parses or syncs what is inside.

use crate::{model::Entry, paths, Config};
use jiff::civil::Date;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteDir {
    pub dir: PathBuf,
    /// A directory the user linked (config override or the entry's
    /// `notes_dir`). snip does not create those without asking.
    pub custom: bool,
}

/// Where an entry's notes live: the per-device override, then the entry's
/// own `notes_dir`, then the default under the data directory.
pub fn dir_for(entry: &Entry, cfg: &Config, data_dir: &Path) -> NoteDir {
    if let Some(dir) = cfg.notes.dirs.get(&entry.slug) {
        return NoteDir { dir: paths::expand(dir), custom: true };
    }
    match &entry.notes_dir {
        Some(dir) => NoteDir { dir: paths::expand(dir), custom: true },
        None => NoteDir { dir: data_dir.join("notes").join(&entry.slug), custom: false },
    }
}

pub fn path_for(dir: &Path, date: Date, cfg: &Config) -> PathBuf {
    dir.join(format!("{date}.{}", cfg.notes.extension.trim_start_matches('.')))
}

pub fn template(cfg: &Config, entry: &Entry, date: Date) -> String {
    let tags: Vec<String> = entry.tags.iter().map(|t| format!("#{t}")).collect();
    cfg.notes
        .template
        .replace("{entry}", &entry.name)
        .replace("{date}", &date.to_string())
        .replace("{tags}", &tags.join(" "))
}

/// Creates the note from the template if it does not exist yet. The
/// directory must exist. Returns whether the file was created.
pub fn prepare(path: &Path, template: &str) -> io::Result<bool> {
    if path.exists() {
        return Ok(false);
    }
    fs::write(path, template)?;
    Ok(true)
}

/// After the editor exits: a note that still equals the template is deleted.
/// Returns whether the note was kept.
pub fn finish(path: &Path, template: &str) -> io::Result<bool> {
    match fs::read_to_string(path) {
        Ok(text) if text == template => {
            fs::remove_file(path)?;
            Ok(false)
        }
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// An entry's notes, newest first.
pub fn list(dir: &Path, cfg: &Config) -> Vec<(Date, PathBuf)> {
    let extension = cfg.notes.extension.trim_start_matches('.');
    let mut notes: Vec<(Date, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|file| {
            let path = file.path();
            if path.extension().and_then(|e| e.to_str()) != Some(extension) {
                return None;
            }
            let date = path.file_stem()?.to_str()?.parse::<Date>().ok()?;
            Some((date, path))
        })
        .collect();
    notes.sort_by(|a, b| b.0.cmp(&a.0));
    notes
}
