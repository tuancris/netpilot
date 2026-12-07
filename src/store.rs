//! What NetPilot remembers between runs, in `history.json`:
//!
//! * per access point: average measured score and best speed. Keys are
//!   salted hashes of the BSSID, so the file does not list the hardware
//!   addresses of the networks you visit;
//! * the activity log (switches, rollbacks, tests) and speed test results.
//!
//! Everything stays on this computer. The file is a few kilobytes.

use std::{
    collections::HashMap,
    fs,
    hash::{Hash, Hasher},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};

use crate::{model::Mac, util};

const MAX_EVENTS: usize = 300;
const MAX_SPEEDS: usize = 60;
const MAX_APS: usize = 400;
/// Forget access points not seen for this long.
const AP_TTL: u64 = 90 * util::DAY;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ApStats {
    pub score: f64,
    pub samples: u32,
    pub best_mbps: Option<f64>,
    pub last_seen: u64,
    /// Until when Autopilot avoids this AP after a failed switch.
    #[serde(default)]
    pub avoid_until: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventKind {
    Switched,
    RolledBack,
    Failed,
    Suggested,
    SpeedTest,
    FindFastest,
    Note,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub at: u64,
    pub kind: EventKind,
    pub text: String,
    #[serde(default)]
    pub before: Option<f64>,
    #[serde(default)]
    pub after: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeedResult {
    pub at: u64,
    pub network: String,
    pub band: String,
    pub ping_ms: Option<f64>,
    pub down_mbps: Option<f64>,
    pub up_mbps: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    salt: u64,
    aps: HashMap<String, ApStats>,
    pub events: Vec<Event>,
    pub speeds: Vec<SpeedResult>,
}

fn path() -> PathBuf {
    crate::sys::data_dir().join("history.json")
}

impl Store {
    pub fn load() -> Store {
        let mut store: Store = fs::read(path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if store.salt == 0 {
            store.salt = random_u64() | 1;
        }
        let now = util::now();
        store
            .aps
            .retain(|_, s| now.saturating_sub(s.last_seen) < AP_TTL);
        store
    }

    pub fn save(&self) -> Result<(), String> {
        let p = path();
        if let Some(dir) = p.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = p.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec(self).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        fs::rename(&tmp, &p).map_err(|e| e.to_string())
    }

    fn key(&self, bssid: &Mac) -> String {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.salt.hash(&mut h);
        bssid.0.hash(&mut h);
        format!("{:016x}", h.finish())
    }

    pub fn ap(&self, bssid: &Mac) -> Option<&ApStats> {
        self.aps.get(&self.key(bssid))
    }

    /// Fold one measured score into the AP's running average.
    pub fn record(&mut self, bssid: &Mac, score: f64, now: u64) {
        let key = self.key(bssid);
        let s = self.aps.entry(key).or_default();
        // Average over roughly the last 100 samples (5 minutes at 3 s).
        s.score = crate::score::ema(
            (s.samples > 0).then_some(s.score),
            score,
            0.02_f64.max(1.0 / f64::from(s.samples + 1)),
        );
        s.samples = s.samples.saturating_add(1);
        s.last_seen = now;
        if self.aps.len() > MAX_APS {
            let oldest = self
                .aps
                .iter()
                .min_by_key(|(_, s)| s.last_seen)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                self.aps.remove(&k);
            }
        }
    }

    pub fn record_speed(&mut self, bssid: &Mac, mbps: f64, now: u64) {
        let key = self.key(bssid);
        let s = self.aps.entry(key).or_default();
        s.best_mbps = Some(s.best_mbps.map_or(mbps, |b| b.max(mbps)));
        s.last_seen = now;
    }

    pub fn avoid(&mut self, bssid: &Mac, until: u64) {
        let key = self.key(bssid);
        self.aps.entry(key).or_default().avoid_until = until;
    }

    pub fn avoided(&self, bssid: &Mac, now: u64) -> bool {
        self.ap(bssid).is_some_and(|s| s.avoid_until > now)
    }

    pub fn log(&mut self, kind: EventKind, text: String, before: Option<f64>, after: Option<f64>) {
        self.events.push(Event {
            at: util::now(),
            kind,
            text,
            before,
            after,
        });
        if self.events.len() > MAX_EVENTS {
            let extra = self.events.len() - MAX_EVENTS;
            self.events.drain(..extra);
        }
    }

    pub fn add_speed(&mut self, result: SpeedResult) {
        self.speeds.push(result);
        if self.speeds.len() > MAX_SPEEDS {
            let extra = self.speeds.len() - MAX_SPEEDS;
            self.speeds.drain(..extra);
        }
    }
}

/// Seed from the clock, the process and the address of a stack value. Good
/// enough for a hash salt and random DNS names; not for cryptography.
pub fn random_u64() -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::time::SystemTime::now().hash(&mut h);
    std::process::id().hash(&mut h);
    let local = 0u8;
    (&local as *const u8 as usize).hash(&mut h);
    std::thread::current().id().hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ap_stats_are_keyed_by_salted_hash() {
        let mut a = Store {
            salt: 7,
            ..Store::default()
        };
        let mac = Mac([1, 2, 3, 4, 5, 6]);
        a.record(&mac, 80.0, 100);
        a.record(&mac, 40.0, 101);
        let s = a.ap(&mac).unwrap();
        assert!((s.score - 60.0).abs() < 1e-9, "{}", s.score);
        assert_eq!(s.samples, 2);
        let json = serde_json::to_string(&a).unwrap();
        assert!(!json.contains("01:02:03") && !json.contains("[1,2,3"));
        let b = Store {
            salt: 8,
            ..Store::default()
        };
        assert_ne!(a.key(&mac), b.key(&mac));
    }

    #[test]
    fn avoid_and_caps() {
        let mut s = Store {
            salt: 1,
            ..Store::default()
        };
        let mac = Mac([9; 6]);
        s.avoid(&mac, 500);
        assert!(s.avoided(&mac, 499));
        assert!(!s.avoided(&mac, 500));
        for i in 0..(MAX_EVENTS + 5) {
            s.log(EventKind::Note, i.to_string(), None, None);
        }
        assert_eq!(s.events.len(), MAX_EVENTS);
        assert_eq!(s.events[0].text, "5");
    }
}
