//! snip-core: the data model, storage and every rule of snip.
//!
//! The CLI, the TUI and the server all go through this crate, so they cannot
//! disagree. Nothing here reads the system clock: the current time comes in
//! through [`Ctx`], which is what makes the rules testable.

pub mod cal;
pub mod config;
pub mod error;
pub mod export;
pub mod hlc;
pub mod model;
pub mod notes;
pub mod ops;
pub mod parse;
pub mod paths;
pub mod pomodoro;
pub mod relay;
pub mod stats;
pub mod status;
pub mod store;
pub mod sync;
pub mod timer;

pub use config::Config;
pub use error::{Error, Result};
pub use store::Store;

use jiff::tz::TimeZone;

/// Everything a rule needs besides the database: the time, the timezone used
/// for rendering and day bucketing, and the config.
#[derive(Clone, Debug)]
pub struct Ctx {
    /// UTC milliseconds.
    pub now: i64,
    pub tz: TimeZone,
    pub cfg: Config,
}

impl Ctx {
    pub fn new(now: i64, tz: TimeZone, cfg: Config) -> Self {
        Ctx { now, tz, cfg }
    }

    pub fn cal(&self) -> cal::Cal {
        cal::Cal {
            tz: self.tz.clone(),
            day_start_min: self.cfg.day_start_min(),
            week_start: self.cfg.week_start_day(),
        }
    }
}
