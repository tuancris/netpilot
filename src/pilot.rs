//! Ranking access points and deciding when to move.
//!
//! ```text
//! Monitoring ─(score < 55 for 15 s)─► Degraded ─► scan ─► rank ─► policy
//!     ▲                                                          │
//!     │       ┌── Suggest (notify, one click) ◄── mode=Suggest ──┤
//!     │       │                                                  ▼ mode=Auto
//!     └── Cooldown ◄── Verify 15 s ◄── Switching ◄───────────────┘
//!                         │ worse or offline
//!                         └─► Rollback to the previous AP, avoid the new one 10 min
//! ```
//!
//! Everything here is pure: the engine feeds observations in and carries the
//! returned decision out. That keeps the policy testable without a radio.

use std::collections::HashMap;

use crate::{
    i18n::tr,
    model::{Band, Bss, Link, Mac},
    score::{self, Client, Prediction},
    settings::{Mode, Settings},
    store::Store,
};

pub const DEGRADED_BELOW: f64 = 55.0;
pub const DEGRADED_FOR: u64 = 15;
pub const COOLDOWN: u64 = 120;
pub const VERIFY_FOR: u64 = 15;
pub const AVOID_FOR: u64 = 10 * 60;
pub const SCAN_EVERY: u64 = 60;
/// Suggest the same access point again only after this long.
pub const RESUGGEST: u64 = 15 * 60;
/// A switch is allowed without degradation when the gain is this much larger.
const CLEAR_WIN: f64 = 10.0;
const MIN_CONFIDENCE: f64 = 0.6;
/// Extra gain required to move to a different network that NetPilot has never
/// measured: a stronger radio there says nothing about its Internet uplink.
const NEW_NETWORK_EXTRA: f64 = 10.0;
/// After you pick an access point by hand, Autopilot leaves it alone this long
/// unless the connection actually degrades.
pub const MANUAL_HOLD: u64 = 30 * 60;

/// SSIDs that are usually a phone sharing mobile data. Never chosen
/// automatically: they are metered and often slower than they look.
const HOTSPOT_HINTS: &[&str] = &[
    "iphone",
    "ipad",
    "android",
    "galaxy",
    "redmi",
    "xiaomi",
    "poco",
    "oppo",
    "vivo",
    "realme",
    "oneplus",
    "pixel",
    "nokia",
    "hotspot",
    "mobile",
    "'s phone",
    "’s phone",
];

pub fn looks_like_hotspot(ssid: &str) -> bool {
    let s = ssid.to_lowercase();
    HOTSPOT_HINTS.iter().any(|h| s.contains(h))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub bss: Bss,
    pub prediction: Prediction,
    pub current: bool,
    /// Can be joined with a saved profile and is allowed by the settings.
    pub eligible: bool,
    /// Probably a phone hotspot: can be joined by hand, never automatically.
    pub hotspot: bool,
    /// Can be joined by hand: a saved network that is not the current AP.
    /// Wider than `eligible`, which also applies the automatic-switch rules.
    pub joinable: bool,
    /// NetPilot has measured this access point before.
    pub measured: bool,
    pub why_not: Option<String>,
    /// Why it would be better than the current AP.
    pub reasons: Vec<String>,
}

/// Rank everything in the scan. Best first; the current AP is included so its
/// prediction can be compared on equal terms.
pub fn rank(
    scan: &[Bss],
    link: Option<&Link>,
    store: &Store,
    settings: &Settings,
    now: u64,
) -> Vec<Candidate> {
    let client = link
        .map(|l| Client::from_link(l.phy, l.band))
        .unwrap_or_default();
    let mut per_channel: HashMap<(Band, u32), Vec<&str>> = HashMap::new();
    for b in scan {
        if let Some(ch) = b.channel {
            per_channel.entry((b.band, ch)).or_default().push(&b.ssid);
        }
    }
    let mut out: Vec<Candidate> = scan
        .iter()
        .map(|b| {
            let co_channel = b
                .channel
                .and_then(|ch| per_channel.get(&(b.band, ch)))
                .map_or(0, |names| names.iter().filter(|&&n| n != b.ssid).count());
            let history = store
                .ap(&b.bssid)
                .filter(|s| s.samples >= 5)
                .map(|s| s.score);
            let prediction = score::predicted(b, client, co_channel, history);
            let current = link.is_some_and(|l| l.bssid == b.bssid);
            let why_not = if current {
                None
            } else if b.profile.is_none() {
                Some(tr!("Not a saved network", "Chưa lưu mật khẩu mạng này").to_string())
            } else if !settings.other_networks && link.is_some_and(|l| l.ssid != b.ssid) {
                Some(
                    tr!(
                        "Different network (allow in Settings)",
                        "Khác tên mạng (bật trong Cài đặt)"
                    )
                    .to_string(),
                )
            } else if store.avoided(&b.bssid, now) {
                Some(
                    tr!(
                        "Paused after a failed switch",
                        "Tạm tránh sau lần chuyển lỗi"
                    )
                    .to_string(),
                )
            } else if client.max_width < 160 && b.band == Band::G6 && !client.has_6ghz {
                Some(
                    tr!(
                        "This adapter may not support 6 GHz",
                        "Card mạng có thể không hỗ trợ 6 GHz"
                    )
                    .to_string(),
                )
            } else {
                None
            };
            let other_network = link.is_some_and(|l| l.ssid != b.ssid);
            Candidate {
                bss: b.clone(),
                prediction,
                current,
                eligible: !current && why_not.is_none(),
                joinable: !current && b.profile.is_some(),
                hotspot: other_network && looks_like_hotspot(&b.ssid),
                measured: history.is_some(),
                why_not,
                reasons: Vec::new(),
            }
        })
        .collect();
    out.sort_by(|a, b| b.prediction.score.total_cmp(&a.prediction.score));
    if let Some(cur) = out.iter().find(|c| c.current).cloned() {
        for c in out.iter_mut().filter(|c| !c.current) {
            c.reasons = reasons(&c.bss, &cur.bss, &c.prediction, &cur.prediction);
        }
    }
    out
}

fn reasons(new: &Bss, cur: &Bss, pn: &Prediction, pc: &Prediction) -> Vec<String> {
    let mut out = Vec::new();
    if new.rssi >= cur.rssi + 6 {
        out.push(format!(
            "{} ({} → {} dBm)",
            tr!("stronger signal", "sóng mạnh hơn"),
            cur.rssi,
            new.rssi
        ));
    }
    if new.band > cur.band && new.band != Band::Unknown {
        out.push(format!("{} → {}", cur.band.label(), new.band.label()));
    }
    if let (Some(a), Some(b)) = (new.busy_pct, cur.busy_pct) {
        if a + 15 <= b {
            out.push(format!(
                "{} ({b}% → {a}%)",
                tr!("less busy channel", "kênh ít bận hơn")
            ));
        }
    }
    if let (Some(a), Some(b)) = (new.stations, cur.stations) {
        if a + 10 <= b {
            out.push(format!(
                "{} ({b} → {a})",
                tr!("fewer devices", "ít thiết bị hơn")
            ));
        }
    }
    if new.phy > cur.phy {
        out.push(format!("{} → {}", cur.phy.label(), new.phy.label()));
    } else if new.width > cur.width {
        out.push(format!(
            "{} {} → {} MHz",
            tr!("channel", "kênh"),
            cur.width,
            new.width
        ));
    }
    if out.is_empty() && pn.mbps > pc.mbps * 1.3 {
        out.push(format!("~{:.0} → ~{:.0} Mbit/s", pc.mbps, pn.mbps));
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Vpn,
    Busy,
    Task,
}

impl Block {
    pub fn label(&self) -> &'static str {
        match self {
            Block::Vpn => tr!("VPN is active", "Đang bật VPN"),
            Block::Busy => tr!("call or upload in progress", "đang gọi hoặc tải lên"),
            Block::Task => tr!("busy switching or testing", "đang chuyển hoặc đo mạng"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Monitoring,
    Degraded {
        since: u64,
    },
    Verifying {
        to: Mac,
        from: Option<(Mac, String, String)>,
        before: Option<f64>,
        until: u64,
        scores: Vec<f64>,
    },
    Cooldown {
        until: u64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    Nothing,
    Scan,
    Suggest(Candidate),
    Switch(Candidate),
    Verified {
        to: Mac,
        before: Option<f64>,
        after: Option<f64>,
    },
    /// Go back to `(bssid, ssid, profile)`.
    Rollback {
        to: (Mac, String, String),
        failed: Mac,
        before: Option<f64>,
        after: Option<f64>,
    },
}

pub struct Obs<'a> {
    pub now: u64,
    pub link: Option<&'a Link>,
    pub online: bool,
    /// Smoothed measured score of the current connection.
    pub score: Option<f64>,
    pub ranked: &'a [Candidate],
    pub scan_at: Option<u64>,
    pub block: Option<Block>,
}

#[derive(Debug)]
pub struct Pilot {
    pub phase: Phase,
    last_scan_request: u64,
    suggested: HashMap<Mac, u64>,
    /// You chose an access point by hand: no automatic move before this time
    /// unless the connection degrades.
    pub hold_until: u64,
}

impl Default for Pilot {
    fn default() -> Self {
        Pilot {
            phase: Phase::Monitoring,
            last_scan_request: 0,
            suggested: HashMap::new(),
            hold_until: 0,
        }
    }
}

impl Pilot {
    /// You switched by hand: drop any pending verification and keep this AP.
    pub fn manual(&mut self, now: u64) {
        self.phase = Phase::Monitoring;
        self.hold_until = now + MANUAL_HOLD;
    }

    pub fn status(&self, now: u64) -> String {
        match &self.phase {
            Phase::Monitoring if self.hold_until > now => format!(
                "{} {} min",
                tr!(
                    "Keeping the access point you chose for",
                    "Giữ điểm phát bạn đã chọn thêm"
                ),
                (self.hold_until - now).div_ceil(60)
            ),
            Phase::Monitoring => tr!("Watching", "Đang theo dõi").into(),
            Phase::Degraded { since } => format!(
                "{} {}s",
                tr!("Connection degraded for", "Kết nối kém đã"),
                now.saturating_sub(*since)
            ),
            Phase::Verifying { until, .. } => {
                format!(
                    "{} ({}s)",
                    tr!("Checking the new access point", "Đang kiểm tra AP mới"),
                    until.saturating_sub(now)
                )
            }
            Phase::Cooldown { until } => format!(
                "{} {}s",
                tr!(
                    "Pausing before the next switch:",
                    "Chờ trước lần chuyển tiếp theo:"
                ),
                until.saturating_sub(now)
            ),
        }
    }

    /// The best candidate worth moving to, if any: the highest prediction
    /// that clears its own bar. Another access point of the same network needs
    /// `min_gain` (plus `CLEAR_WIN` while the connection is still fine); a
    /// different network that was never measured needs `NEW_NETWORK_EXTRA` more.
    pub fn best<'a>(
        &self,
        obs: &Obs<'a>,
        settings: &Settings,
        degraded: bool,
    ) -> Option<&'a Candidate> {
        let current = obs.ranked.iter().find(|c| c.current)?;
        let base = if degraded {
            settings.min_gain
        } else {
            settings.min_gain + CLEAR_WIN
        };
        obs.ranked.iter().find(|c| {
            if !c.eligible || c.hotspot || c.prediction.confidence < MIN_CONFIDENCE {
                return false;
            }
            let other_network = c.bss.ssid != current.bss.ssid;
            let needed = if other_network && !c.measured {
                base + NEW_NETWORK_EXTRA
            } else {
                base
            };
            c.prediction.score - current.prediction.score >= needed
        })
    }

    /// The engine tells us it started a switch.
    pub fn switching(&mut self, to: Mac, from: Option<&Link>, before: Option<f64>, now: u64) {
        self.phase = Phase::Verifying {
            to,
            from: from.map(|l| (l.bssid, l.ssid.clone(), l.profile.clone())),
            before,
            until: now + VERIFY_FOR + 10,
            scores: Vec::new(),
        };
    }

    pub fn tick(&mut self, obs: &Obs, settings: &Settings) -> Decision {
        let now = obs.now;
        let scan_fresh = obs
            .scan_at
            .is_some_and(|t| now.saturating_sub(t) <= SCAN_EVERY + 30);

        // Verification of a switch in progress.
        if let Phase::Verifying {
            to,
            from,
            before,
            until,
            scores,
        } = &mut self.phase
        {
            if obs.online && obs.link.is_some_and(|link| link.bssid == *to) {
                if let Some(s) = obs.score {
                    scores.push(s);
                }
                // Once online, verify over VERIFY_FOR seconds of samples.
                if scores.len() == 1 {
                    *until = (*until).min(now + VERIFY_FOR);
                }
            }
            if now < *until {
                return Decision::Nothing;
            }
            let after = (!scores.is_empty()).then(|| {
                let tail = &scores[scores.len().saturating_sub(3)..];
                tail.iter().sum::<f64>() / tail.len() as f64
            });
            let (to, from, before) = (*to, from.clone(), *before);
            self.phase = Phase::Cooldown {
                until: now + COOLDOWN,
            };
            let worse = match (after, before) {
                (None, _) => true,
                (Some(a), Some(b)) => a + 3.0 < b,
                (Some(_), None) => false,
            };
            return match (worse, from) {
                (true, Some(from)) if from.0 != to => Decision::Rollback {
                    to: from,
                    failed: to,
                    before,
                    after,
                },
                _ => Decision::Verified { to, before, after },
            };
        }

        if let Phase::Cooldown { until } = self.phase {
            if now < until {
                return Decision::Nothing;
            }
            self.phase = Phase::Monitoring;
        }

        // Degradation tracking.
        let low = obs.link.is_some() && obs.score.is_some_and(|s| s < DEGRADED_BELOW);
        self.phase = match (&self.phase, low) {
            (Phase::Monitoring, true) => Phase::Degraded { since: now },
            (Phase::Degraded { .. }, false) => Phase::Monitoring,
            (p, _) => p.clone(),
        };
        let degraded = matches!(self.phase, Phase::Degraded { since } if now.saturating_sub(since) >= DEGRADED_FOR);

        if obs.link.is_none() {
            return Decision::Nothing;
        }

        // Keep the scan fresh: often when degraded, once a minute otherwise.
        let scan_every = if degraded { 15 } else { SCAN_EVERY };
        let scan_age = obs.scan_at.map_or(u64::MAX, |t| now.saturating_sub(t));
        if scan_age >= scan_every && now.saturating_sub(self.last_scan_request) >= scan_every {
            self.last_scan_request = now;
            return Decision::Scan;
        }
        if !scan_fresh || settings.mode == Mode::Watch {
            return Decision::Nothing;
        }

        // Respect a hand-picked AP while it keeps working.
        if now < self.hold_until && !degraded {
            return Decision::Nothing;
        }

        let Some(best) = self.best(obs, settings, degraded) else {
            return Decision::Nothing;
        };
        if settings.mode == Mode::Auto && obs.block.is_none() {
            return Decision::Switch(best.clone());
        }
        let last = self.suggested.get(&best.bss.bssid).copied().unwrap_or(0);
        if now.saturating_sub(last) >= RESUGGEST {
            self.suggested.insert(best.bss.bssid, now);
            return Decision::Suggest(best.clone());
        }
        Decision::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Phy;

    fn bss(last: u8, ssid: &str, rssi: i32, band: Band, saved: bool) -> Bss {
        Bss {
            ssid: ssid.into(),
            bssid: Mac([2, 0, 0, 0, 0, last]),
            rssi,
            mhz: if band == Band::G2 { 2437 } else { 5180 },
            channel: Some(if band == Band::G2 {
                6
            } else {
                36 + u32::from(last) * 4
            }),
            band,
            phy: if band == Band::G2 { Phy::N } else { Phy::Ac },
            width: if band == Band::G2 { 20 } else { 80 },
            streams: 2,
            max_mbps: 0.0,
            stations: Some(10),
            busy_pct: Some(20),
            secure: true,
            profile: saved.then(|| ssid.to_string()),
        }
    }

    fn link(b: &Bss) -> Link {
        Link {
            ssid: b.ssid.clone(),
            bssid: b.bssid,
            profile: b.ssid.clone(),
            rssi: Some(b.rssi),
            band: b.band,
            phy: b.phy,
            ..Link::default()
        }
    }

    fn setup(mode: Mode) -> (Vec<Bss>, Settings, Store) {
        let scan = vec![
            bss(1, "Office", -78, Band::G5, true), // current, far away
            bss(2, "Office", -50, Band::G5, true), // near
            bss(3, "Cafe", -45, Band::G5, true),   // other network
            bss(4, "Office", -40, Band::G5, false),
        ];
        let settings = Settings {
            mode,
            other_networks: false,
            ..Settings::default()
        };
        (scan, settings, Store::default())
    }

    #[test]
    fn auto_moves_to_a_clearly_better_saved_network() {
        // Current network is weak; another saved network is strong.
        let scan = vec![
            bss(1, "Office", -80, Band::G2, true),
            bss(2, "Home-5G", -42, Band::G5, true),
            bss(3, "Tuan's iPhone", -35, Band::G5, true),
        ];
        let settings = Settings {
            mode: Mode::Auto,
            ..Settings::default()
        };
        assert!(settings.other_networks, "on by default");
        let l = link(&scan[0]);
        let ranked = rank(&scan, Some(&l), &Store::default(), &settings, 0);
        let phone = ranked
            .iter()
            .find(|c| c.bss.bssid == scan[2].bssid)
            .unwrap();
        assert!(
            phone.hotspot && phone.eligible,
            "hotspots stay joinable by hand"
        );
        let mut p = Pilot::default();
        let d = run(
            &mut p,
            &scan,
            &l,
            &settings,
            &Store::default(),
            1000,
            80.0,
            None,
        );
        assert!(
            matches!(d, Decision::Switch(ref c) if c.bss.ssid == "Home-5G"),
            "{d:?}"
        );
    }

    #[test]
    fn unmeasured_networks_need_a_larger_gain() {
        let scan = vec![
            bss(1, "Office", -60, Band::G5, true),
            bss(2, "Cafe", -52, Band::G5, true),
        ];
        let settings = Settings {
            mode: Mode::Auto,
            ..Settings::default()
        };
        let l = link(&scan[0]);
        let ranked = rank(&scan, Some(&l), &Store::default(), &settings, 0);
        let gain = ranked[0].prediction.score
            - ranked.iter().find(|c| c.current).unwrap().prediction.score;
        let obs = Obs {
            now: 1000,
            link: Some(&l),
            online: true,
            score: Some(40.0),
            ranked: &ranked,
            scan_at: Some(1000),
            block: None,
        };
        let p = Pilot::default();
        // A gain that would move between APs of one network is not enough
        // to jump to an unknown network.
        if gain < settings.min_gain + NEW_NETWORK_EXTRA {
            assert!(p.best(&obs, &settings, true).is_none(), "gain {gain}");
        }
    }

    #[test]
    fn hotspot_names() {
        assert!(looks_like_hotspot("Tuan's iPhone"));
        assert!(looks_like_hotspot("Galaxy A54 1234"));
        assert!(looks_like_hotspot("AndroidAP_7F2"));
        assert!(!looks_like_hotspot("SONHA"));
        assert!(!looks_like_hotspot("Viettel_5G"));
    }

    #[test]
    fn ranking_respects_profiles_and_networks() {
        let (scan, settings, store) = setup(Mode::Auto);
        let l = link(&scan[0]);
        let ranked = rank(&scan, Some(&l), &store, &settings, 0);
        assert!(
            ranked
                .iter()
                .find(|c| c.bss.bssid == scan[1].bssid)
                .unwrap()
                .eligible
        );
        assert!(
            !ranked
                .iter()
                .find(|c| c.bss.ssid == "Cafe")
                .unwrap()
                .eligible
        );
        let unsaved = ranked
            .iter()
            .find(|c| c.bss.bssid == scan[3].bssid)
            .unwrap();
        assert!(!unsaved.eligible && unsaved.bss.profile.is_none());
        let near = ranked
            .iter()
            .find(|c| c.bss.bssid == scan[1].bssid)
            .unwrap();
        assert!(
            near.reasons.iter().any(|r| r.contains("-78 → -50")),
            "{:?}",
            near.reasons
        );

        let open = Settings {
            other_networks: true,
            ..settings
        };
        let ranked = rank(&scan, Some(&l), &store, &open, 0);
        assert!(
            ranked
                .iter()
                .find(|c| c.bss.ssid == "Cafe")
                .unwrap()
                .eligible
        );
    }

    fn run(
        pilot: &mut Pilot,
        scan: &[Bss],
        l: &Link,
        settings: &Settings,
        store: &Store,
        now: u64,
        score: f64,
        block: Option<Block>,
    ) -> Decision {
        let ranked = rank(scan, Some(l), store, settings, now);
        let obs = Obs {
            now,
            link: Some(l),
            online: true,
            score: Some(score),
            ranked: &ranked,
            scan_at: Some(now),
            block,
        };
        pilot.tick(&obs, settings)
    }

    #[test]
    fn auto_mode_switches_only_after_sustained_degradation() {
        let (scan, settings, store) = setup(Mode::Auto);
        let l = link(&scan[0]);
        let mut p = Pilot::default();
        // A clearly better AP (gain >= min_gain + 10) is taken even when healthy.
        // Make it marginal by using a closer current AP.
        let mut near_scan = scan.clone();
        near_scan[0].rssi = -60;
        let l2 = link(&near_scan[0]);
        assert_eq!(
            run(&mut p, &near_scan, &l2, &settings, &store, 1000, 80.0, None),
            Decision::Nothing
        );
        // Far current AP, healthy score: the near one is a clear win.
        let d = run(&mut p, &scan, &l, &settings, &store, 1001, 80.0, None);
        assert!(
            matches!(d, Decision::Switch(ref c) if c.bss.bssid == scan[1].bssid),
            "{d:?}"
        );
    }

    #[test]
    fn suggest_mode_suggests_once_and_blocks_respected() {
        let (scan, settings, store) = setup(Mode::Suggest);
        let l = link(&scan[0]);
        let mut p = Pilot::default();
        assert!(matches!(
            run(&mut p, &scan, &l, &settings, &store, 1000, 40.0, None),
            Decision::Suggest(_)
        ));
        assert_eq!(
            run(&mut p, &scan, &l, &settings, &store, 1003, 40.0, None),
            Decision::Nothing
        );

        let auto = Settings {
            mode: Mode::Auto,
            ..settings
        };
        let mut p = Pilot::default();
        let d = run(
            &mut p,
            &scan,
            &l,
            &auto,
            &store,
            1000,
            40.0,
            Some(Block::Vpn),
        );
        assert!(
            matches!(d, Decision::Suggest(_)),
            "VPN must turn a switch into a suggestion: {d:?}"
        );
    }

    #[test]
    fn hand_picked_ap_is_kept_until_it_degrades() {
        let (scan, settings, store) = setup(Mode::Auto);
        // You picked the far AP even though a clearly better one is nearby.
        let l = link(&scan[0]);
        let mut p = Pilot::default();
        p.phase = Phase::Cooldown { until: 2000 };
        p.manual(1000);
        assert_eq!(p.phase, Phase::Monitoring, "a hand pick ends any cooldown");
        for t in 1000..1060 {
            let d = run(&mut p, &scan, &l, &settings, &store, t, 80.0, None);
            assert!(matches!(d, Decision::Nothing | Decision::Scan), "{d:?}");
        }
        // It really degrades: Autopilot may step in again.
        let mut last = Decision::Nothing;
        for t in 1060..1100 {
            last = run(&mut p, &scan, &l, &settings, &store, t, 30.0, None);
            if matches!(last, Decision::Switch(_)) {
                break;
            }
        }
        assert!(matches!(last, Decision::Switch(_)), "{last:?}");
    }

    #[test]
    fn avoided_ap_stays_joinable_by_hand() {
        let (scan, settings, mut store) = setup(Mode::Auto);
        let l = link(&scan[0]);
        store.avoid(&scan[1].bssid, 5000);
        let ranked = rank(&scan, Some(&l), &store, &settings, 1000);
        let c = ranked
            .iter()
            .find(|c| c.bss.bssid == scan[1].bssid)
            .unwrap();
        assert!(!c.eligible && c.joinable);
        let unsaved = ranked
            .iter()
            .find(|c| c.bss.bssid == scan[3].bssid)
            .unwrap();
        assert!(!unsaved.joinable);
        let current = ranked.iter().find(|c| c.current).unwrap();
        assert!(!current.joinable);
    }

    #[test]
    fn watch_mode_never_acts() {
        let (scan, settings, store) = setup(Mode::Watch);
        let l = link(&scan[0]);
        let mut p = Pilot::default();
        for t in 0..60 {
            let d = run(&mut p, &scan, &l, &settings, &store, 1000 + t, 10.0, None);
            assert!(matches!(d, Decision::Nothing | Decision::Scan), "{d:?}");
        }
    }

    #[test]
    fn verify_rolls_back_when_worse_and_keeps_when_better() {
        let (scan, settings, store) = setup(Mode::Auto);
        let from = link(&scan[0]);
        let to = link(&scan[1]);

        let mut p = Pilot::default();
        p.switching(to.bssid, Some(&from), Some(60.0), 100);
        let mut last = Decision::Nothing;
        for t in 100..140 {
            last = run(&mut p, &scan, &to, &settings, &store, t, 30.0, None);
            if last != Decision::Nothing {
                break;
            }
        }
        assert!(
            matches!(last, Decision::Rollback { ref to, .. } if to.0 == from.bssid),
            "{last:?}"
        );
        assert!(matches!(p.phase, Phase::Cooldown { .. }));

        let mut p = Pilot::default();
        p.switching(to.bssid, Some(&from), Some(40.0), 100);
        let mut last = Decision::Nothing;
        for t in 100..140 {
            last = run(&mut p, &scan, &to, &settings, &store, t, 85.0, None);
            if last != Decision::Nothing {
                break;
            }
        }
        assert!(
            matches!(last, Decision::Verified { after: Some(a), .. } if a > 80.0),
            "{last:?}"
        );
    }

    #[test]
    fn offline_after_switch_rolls_back() {
        let (scan, settings, store) = setup(Mode::Auto);
        let from = link(&scan[0]);
        let mut p = Pilot::default();
        p.switching(scan[1].bssid, Some(&from), Some(50.0), 100);
        let ranked = rank(&scan, None, &store, &settings, 200);
        let obs = Obs {
            now: 200,
            link: None,
            online: false,
            score: None,
            ranked: &ranked,
            scan_at: None,
            block: None,
        };
        assert!(matches!(p.tick(&obs, &settings), Decision::Rollback { .. }));
    }

    #[test]
    fn asks_for_scans() {
        let (scan, settings, store) = setup(Mode::Suggest);
        let l = link(&scan[0]);
        let ranked = rank(&scan, Some(&l), &store, &settings, 0);
        let mut p = Pilot::default();
        let obs = Obs {
            now: 5000,
            link: Some(&l),
            online: true,
            score: Some(90.0),
            ranked: &ranked,
            scan_at: None,
            block: None,
        };
        assert_eq!(p.tick(&obs, &settings), Decision::Scan);
        assert_eq!(p.tick(&obs, &settings), Decision::Nothing);
    }
}
