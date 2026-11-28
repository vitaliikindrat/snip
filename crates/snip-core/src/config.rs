use crate::{parse, Error, Result};
use jiff::civil::Weekday;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Output {
    Text,
    Json,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StaleAction {
    Warn,
    Cap,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub output: Output,
    /// Empty: `$VISUAL`, then `$EDITOR`, then `vi`.
    pub editor: String,
    pub day_start: String,
    pub week_start: String,
    pub session_gap: String,
    pub streak_min: String,
    pub stale_after: String,
    pub stale_action: StaleAction,
    pub notes: Notes,
    pub pomodoro: Pomodoro,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<Server>,
    /// TUI action name to key, see `snip config show`.
    pub keys: BTreeMap<String, String>,
    /// Colour role to colour name, overriding the ANSI defaults.
    pub theme: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Notes {
    pub extension: String,
    pub template: String,
    /// Per-device overrides of an entry's notes directory, keyed by slug.
    pub dirs: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Pomodoro {
    pub work: String,
    #[serde(rename = "break")]
    pub short_break: String,
    pub long_break: String,
    pub long_break_every: u32,
    pub notify: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Server {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_file: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            output: Output::Text,
            editor: String::new(),
            day_start: "04:00".into(),
            week_start: "monday".into(),
            session_gap: "30m".into(),
            streak_min: "5m".into(),
            stale_after: "4h".into(),
            stale_action: StaleAction::Warn,
            notes: Notes::default(),
            pomodoro: Pomodoro::default(),
            server: None,
            keys: BTreeMap::new(),
            theme: BTreeMap::new(),
        }
    }
}

impl Default for Notes {
    fn default() -> Self {
        Notes { extension: "md".into(), template: "# {entry} — {date}\n\n".into(), dirs: BTreeMap::new() }
    }
}

impl Default for Pomodoro {
    fn default() -> Self {
        Pomodoro {
            work: "25m".into(),
            short_break: "5m".into(),
            long_break: "15m".into(),
            long_break_every: 4,
            notify: true,
        }
    }
}

fn weekday(name: &str) -> Option<Weekday> {
    Some(match name.to_lowercase().as_str() {
        "monday" | "mon" => Weekday::Monday,
        "tuesday" | "tue" => Weekday::Tuesday,
        "wednesday" | "wed" => Weekday::Wednesday,
        "thursday" | "thu" => Weekday::Thursday,
        "friday" | "fri" => Weekday::Friday,
        "saturday" | "sat" => Weekday::Saturday,
        "sunday" | "sun" => Weekday::Sunday,
        _ => return None,
    })
}

impl Config {
    /// A missing file is the defaults. Unknown keys are an error with the
    /// line number, so a typo does not silently do nothing.
    pub fn load(path: &Path) -> Result<Config> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => return Err(Error::user("config", format!("{}: {e}", path.display()))),
        };
        Config::parse(&text).map_err(|e| Error::user("config", format!("{}: {}", path.display(), e.message)))
    }

    pub fn parse(text: &str) -> Result<Config> {
        let cfg: Config = toml::from_str(text).map_err(|e| Error::user("config", e.to_string().trim_end().to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<()> {
        let bad = |key: &str, e: Error| Error::user("config", format!("{key}: {}", e.message));
        parse::hhmm(&self.day_start).map_err(|e| bad("day_start", e))?;
        if weekday(&self.week_start).is_none() {
            return Err(Error::user("config", format!("week_start: unknown weekday {:?}", self.week_start)));
        }
        for (key, value) in [
            ("session_gap", &self.session_gap),
            ("streak_min", &self.streak_min),
            ("stale_after", &self.stale_after),
            ("pomodoro.work", &self.pomodoro.work),
            ("pomodoro.break", &self.pomodoro.short_break),
            ("pomodoro.long_break", &self.pomodoro.long_break),
        ] {
            parse::duration(value).map_err(|e| bad(key, e))?;
        }
        if self.pomodoro.long_break_every == 0 {
            return Err(Error::user("config", "pomodoro.long_break_every: must be at least 1"));
        }
        Ok(())
    }

    /// The resolved config as TOML, for `snip config show`.
    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    // Validated at load, so the fallbacks below are only reached by a Config
    // built in code with a bad string.
    pub fn day_start_min(&self) -> i64 {
        parse::hhmm(&self.day_start).unwrap_or(240)
    }

    pub fn week_start_day(&self) -> Weekday {
        weekday(&self.week_start).unwrap_or(Weekday::Monday)
    }

    pub fn session_gap_ms(&self) -> i64 {
        parse::duration(&self.session_gap).unwrap_or(30 * 60_000)
    }

    pub fn streak_min_ms(&self) -> i64 {
        parse::duration(&self.streak_min).unwrap_or(5 * 60_000)
    }

    pub fn stale_after_ms(&self) -> i64 {
        parse::duration(&self.stale_after).unwrap_or(4 * 3_600_000)
    }

    pub fn work_ms(&self) -> i64 {
        parse::duration(&self.pomodoro.work).unwrap_or(25 * 60_000)
    }

    pub fn break_ms(&self, long: bool) -> i64 {
        let text = if long { &self.pomodoro.long_break } else { &self.pomodoro.short_break };
        parse::duration(text).unwrap_or(if long { 15 * 60_000 } else { 5 * 60_000 })
    }

    /// The server URL, when a `[server]` section names one.
    pub fn server_url(&self) -> Option<&str> {
        self.server.as_ref()?.url.as_deref().filter(|u| !u.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_unknown_keys() {
        let cfg = Config::parse("").unwrap();
        assert_eq!(cfg.day_start_min(), 240);
        assert_eq!(cfg.session_gap_ms(), 1_800_000);
        assert!(cfg.server_url().is_none());

        let err = Config::parse("output = \"text\"\nstale_afterr = \"4h\"\n").unwrap_err();
        assert!(err.message.contains("line 2"), "{}", err.message);
        assert!(Config::parse("session_gap = \"soon\"").is_err());
    }

    #[test]
    fn sections() {
        let cfg = Config::parse(
            "[pomodoro]\nbreak = \"10m\"\n[server]\nurl = \"http://x:7647\"\n[notes.dirs]\nguitar = \"/mnt/g\"\n[keys]\nzen = \"Z\"\n",
        )
        .unwrap();
        assert_eq!(cfg.break_ms(false), 600_000);
        assert_eq!(cfg.server_url(), Some("http://x:7647"));
        assert_eq!(cfg.notes.dirs["guitar"], "/mnt/g");
    }
}
