//! Hybrid logical clock stamps: `(wall_ms, counter, device)`, compared in
//! that order. Every synced record carries one as `updated_at`.

use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Stamp {
    pub wall_ms: u64,
    pub counter: u32,
    pub device: String,
}

impl Stamp {
    /// Older than anything a device can write.
    pub fn zero() -> Self {
        Stamp { wall_ms: 0, counter: 0, device: String::new() }
    }

    /// The next stamp for `device`, given the newest `(wall, counter)` it has
    /// written or seen and its own clock. A device whose clock is slow keeps
    /// stamping past what it has seen, so its fresh writes are not lost.
    pub fn next(last: (u64, u32), now_ms: u64, device: &str) -> Self {
        let (wall_ms, counter) = if now_ms > last.0 { (now_ms, 0) } else { (last.0, last.1 + 1) };
        Stamp { wall_ms, counter, device: device.to_string() }
    }
}

// Fixed widths, so the text form sorts the same way as the struct and SQL can
// compare stamps as strings.
impl fmt::Display for Stamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:015}.{:08}.{}", self.wall_ms, self.counter, self.device)
    }
}

impl FromStr for Stamp {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let mut parts = s.splitn(3, '.');
        let bad = || format!("invalid stamp {s:?}");
        let wall_ms = parts.next().and_then(|p| p.parse().ok()).ok_or_else(bad)?;
        let counter = parts.next().and_then(|p| p.parse().ok()).ok_or_else(bad)?;
        let device = parts.next().ok_or_else(bad)?.to_string();
        Ok(Stamp { wall_ms, counter, device })
    }
}

impl TryFrom<String> for Stamp {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        s.parse()
    }
}

impl From<Stamp> for String {
    fn from(s: Stamp) -> String {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_order_matches_struct_order() {
        let a = Stamp { wall_ms: 999, counter: 12, device: "b".into() };
        let b = Stamp { wall_ms: 1000, counter: 0, device: "a".into() };
        let c = Stamp { wall_ms: 1000, counter: 1, device: "a".into() };
        assert!(a < b && b < c);
        assert!(a.to_string() < b.to_string() && b.to_string() < c.to_string());
        assert_eq!(c.to_string().parse::<Stamp>().unwrap(), c);
    }

    #[test]
    fn slow_clock_still_moves_forward() {
        let seen = (5_000, 3);
        let s = Stamp::next(seen, 1_000, "d");
        assert_eq!((s.wall_ms, s.counter), (5_000, 4));
        let s = Stamp::next(seen, 6_000, "d");
        assert_eq!((s.wall_ms, s.counter), (6_000, 0));
    }
}
