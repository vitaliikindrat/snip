//! What every command needs: the config, the paths, the clock and the
//! database.

use jiff::tz::TimeZone;
use snip_core::{paths, Config, Ctx, Result, Store};
use std::path::PathBuf;

#[derive(Clone)]
pub struct App {
    pub cfg: Config,
    pub config_file: PathBuf,
    pub db_file: PathBuf,
    pub data_dir: PathBuf,
    pub state_dir: PathBuf,
    pub tz: TimeZone,
    /// `SNIP_NOW` pins the clock, for tests: milliseconds or RFC 3339.
    fixed_now: Option<i64>,
}

impl App {
    pub fn load() -> Result<App> {
        let config_file = paths::config_file();
        let fixed_now = std::env::var("SNIP_NOW").ok().and_then(|text| {
            text.parse::<i64>().ok().or_else(|| text.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond()))
        });
        Ok(App {
            cfg: Config::load(&config_file)?,
            config_file,
            db_file: paths::db_file(),
            data_dir: paths::data_dir(),
            state_dir: paths::state_dir(),
            tz: TimeZone::system(),
            fixed_now,
        })
    }

    /// An app rooted in one directory with a pinned clock and timezone, for tests.
    #[cfg(test)]
    pub fn fixed(dir: &std::path::Path, cfg: Config, tz: TimeZone, now: i64) -> App {
        App {
            cfg,
            config_file: dir.join("config.toml"),
            db_file: dir.join("snip.db"),
            data_dir: dir.join("data"),
            state_dir: dir.join("state"),
            tz,
            fixed_now: Some(now),
        }
    }

    /// Moves a pinned clock, for tests.
    #[cfg(test)]
    pub fn set_now(&mut self, now: i64) {
        self.fixed_now = Some(now);
    }

    pub fn now(&self) -> i64 {
        self.fixed_now.unwrap_or_else(|| jiff::Timestamp::now().as_millisecond())
    }

    /// The context for one command or one frame: the time is read once.
    pub fn ctx(&self) -> Ctx {
        Ctx::new(self.now(), self.tz.clone(), self.cfg.clone())
    }

    pub fn store(&self) -> Result<Store> {
        Store::open(&self.db_file)
    }

    pub fn store_read_only(&self) -> Result<Store> {
        Store::open_read_only(&self.db_file)
    }
}
