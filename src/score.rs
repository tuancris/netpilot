//! Quality scores.
//!
//! Two different numbers, never compared with each other:
//!
//! * [`measured`]: how the current connection actually performs, from probes
//!   (latency, loss, jitter), signal strength and link rate.
//! * [`predicted`]: how good an access point should be, from scan data only
//!   (signal, Wi-Fi generation, channel width, how busy it is). Every visible
//!   AP, including the one we are on, gets this score, so access points are
//!   compared on equal terms before switching.

use crate::model::{Band, Bss, Phy};

/// Linear map of `value` from `bad..good` onto 0..100.
fn scale(value: f64, bad: f64, good: f64) -> f64 {
    (((value - bad) / (good - bad)) * 100.0).clamp(0.0, 100.0)
}

/// Logarithmic map, for latency and throughput where doubling matters more than adding.
fn log_scale(value: f64, bad: f64, good: f64) -> f64 {
    let v = value.max(0.001).ln();
    scale(v, bad.ln(), good.ln())
}

pub fn signal(rssi: i32) -> f64 {
    scale(f64::from(rssi), -85.0, -50.0)
}

pub fn latency(ms: f64) -> f64 {
    log_scale(ms, 300.0, 15.0)
}

pub fn loss(pct: f64) -> f64 {
    scale(pct, 10.0, 0.0)
}

pub fn jitter(ms: f64) -> f64 {
    log_scale(ms, 80.0, 3.0)
}

pub fn throughput(mbps: f64) -> f64 {
    log_scale(mbps, 2.0, 400.0)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inputs {
    pub rssi: Option<i32>,
    pub internet_ms: Option<f64>,
    pub loss_pct: Option<f64>,
    pub jitter_ms: Option<f64>,
    /// Measured speed when a recent test exists, otherwise the link rate.
    pub mbps: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Score {
    pub value: f64,
    /// Share of the weights backed by data, 0..1.
    pub confidence: f64,
}

/// 25 % signal, 25 % latency, 20 % loss, 15 % jitter, 15 % throughput.
/// Missing metrics are dropped and the rest re-weighted; confidence drops.
pub fn measured(inputs: &Inputs) -> Option<Score> {
    let parts = [
        (0.25, inputs.rssi.map(signal)),
        (0.25, inputs.internet_ms.map(latency)),
        (0.20, inputs.loss_pct.map(loss)),
        (0.15, inputs.jitter_ms.map(jitter)),
        (0.15, inputs.mbps.map(throughput)),
    ];
    let weight: f64 = parts.iter().filter(|p| p.1.is_some()).map(|p| p.0).sum();
    // Without latency or loss we know nothing about the Internet path.
    if weight < 0.3 || (inputs.internet_ms.is_none() && inputs.loss_pct.is_none()) {
        return None;
    }
    let total: f64 = parts.iter().filter_map(|p| p.1.map(|v| v * p.0)).sum();
    let mut value = total / weight;
    // Total loss means no Internet, whatever the other numbers say.
    if inputs.loss_pct.is_some_and(|l| l >= 99.0) {
        value = 0.0;
    }
    Some(Score {
        value,
        confidence: weight,
    })
}

/// Fraction of the PHY rate usable at this signal level.
fn usable_fraction(rssi: i32) -> f64 {
    const TABLE: [(i32, f64); 7] = [
        (-50, 1.0),
        (-58, 0.85),
        (-65, 0.65),
        (-70, 0.45),
        (-75, 0.28),
        (-80, 0.12),
        (-88, 0.0),
    ];
    if rssi >= TABLE[0].0 {
        return 1.0;
    }
    for pair in TABLE.windows(2) {
        let ((r1, f1), (r2, f2)) = (pair[0], pair[1]);
        if rssi <= r1 && rssi >= r2 {
            let t = f64::from(r1 - rssi) / f64::from(r1 - r2);
            return f1 + (f2 - f1) * t;
        }
    }
    0.0
}

/// What this computer's adapter can do, learned from its current connection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Client {
    pub phy: Phy,
    pub streams: u8,
    pub max_width: u16,
    pub has_6ghz: bool,
}

impl Default for Client {
    fn default() -> Self {
        // A typical laptop: 2x2, at least Wi-Fi 5, 80 MHz.
        Client {
            phy: Phy::Ac,
            streams: 2,
            max_width: 80,
            has_6ghz: false,
        }
    }
}

impl Client {
    /// Never assume less than the link we can see right now.
    pub fn from_link(phy: Phy, band: Band) -> Client {
        let base = Client::default();
        Client {
            phy: phy.max(base.phy),
            streams: 2,
            max_width: if phy >= Phy::Ax { 160 } else { 80 },
            has_6ghz: band == Band::G6,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prediction {
    pub score: f64,
    /// Expected real throughput over the air, Mbit/s.
    pub mbps: f64,
    pub confidence: f64,
}

/// Predicted quality of an access point from scan data. `history` is the
/// average measured score while connected to this AP before, if any.
pub fn predicted(bss: &Bss, client: Client, co_channel: usize, history: Option<f64>) -> Prediction {
    let phy = bss.phy.min(client.phy).max(Phy::Legacy);
    let width = bss.width.min(client.max_width).max(20);
    let streams = bss.streams.min(client.streams).max(1);
    let top =
        if bss.max_mbps > 0.0 && bss.phy == phy && bss.width == width && bss.streams == streams {
            bss.max_mbps
        } else {
            crate::ie::stream_rate(phy, width, 2) * f64::from(streams)
        };
    // Over-the-air efficiency (headers, ACKs, contention) is about 60 %.
    let mut mbps = top * usable_fraction(bss.rssi) * 0.6;
    let mut confidence: f64 = 0.6;
    match bss.busy_pct {
        Some(busy) => {
            mbps *= 1.0 - f64::from(busy.min(95)) / 100.0 * 0.85;
            confidence += 0.15;
        }
        // Unknown load: other networks on the same channel share the air.
        None => mbps /= 1.0 + 0.25 * co_channel as f64,
    }
    if let Some(stations) = bss.stations {
        // Attached devices that are idle cost little; busy ones show up in busy_pct.
        mbps /= 1.0 + f64::from(stations) / 60.0;
        confidence += 0.1;
    }
    if bss.band == Band::G2 {
        // 2.4 GHz suffers interference from everything (neighbours, Bluetooth, microwaves).
        mbps *= 0.8;
    }
    let signal_part = signal(bss.rssi);
    let capacity = throughput(mbps);
    let mut score = 0.45 * signal_part + 0.55 * capacity;
    if let Some(past) = history {
        score = 0.65 * score + 0.35 * past;
        confidence += 0.15;
    }
    Prediction {
        score,
        mbps,
        confidence: confidence.min(1.0),
    }
}

/// Exponential moving average.
pub fn ema(previous: Option<f64>, value: f64, alpha: f64) -> f64 {
    match previous {
        Some(p) => p + alpha * (value - p),
        None => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Mac;

    fn ap(
        rssi: i32,
        band: Band,
        phy: Phy,
        width: u16,
        busy: Option<u8>,
        stations: Option<u16>,
    ) -> Bss {
        let streams = 2;
        Bss {
            ssid: "Office".into(),
            bssid: Mac([2, 0, 0, 0, 0, rssi.unsigned_abs() as u8]),
            rssi,
            band,
            phy,
            width,
            streams,
            max_mbps: crate::ie::stream_rate(phy, width, 2) * 2.0,
            busy_pct: busy,
            stations,
            ..Bss::default()
        }
    }

    #[test]
    fn measured_weights_and_missing_metrics() {
        let perfect = Inputs {
            rssi: Some(-45),
            internet_ms: Some(10.0),
            loss_pct: Some(0.0),
            jitter_ms: Some(1.0),
            mbps: Some(500.0),
        };
        let s = measured(&perfect).unwrap();
        assert!((s.value - 100.0).abs() < 0.01 && (s.confidence - 1.0).abs() < 1e-9);

        let wired = Inputs {
            rssi: None,
            ..perfect.clone()
        };
        let s = measured(&wired).unwrap();
        assert!((s.value - 100.0).abs() < 0.01);
        assert!((s.confidence - 0.75).abs() < 1e-9);

        let offline = Inputs {
            loss_pct: Some(100.0),
            ..perfect.clone()
        };
        assert_eq!(measured(&offline).unwrap().value, 0.0);

        assert!(measured(&Inputs {
            rssi: Some(-50),
            ..Inputs::default()
        })
        .is_none());
    }

    #[test]
    fn scores_move_the_right_way() {
        assert!(latency(20.0) > latency(80.0));
        assert!(jitter(2.0) > jitter(30.0));
        assert!(signal(-55) > signal(-75));
        assert!(throughput(300.0) > throughput(20.0));
        assert_eq!(signal(-40), 100.0);
        assert_eq!(signal(-95), 0.0);
    }

    #[test]
    fn prefers_strong_quiet_5ghz() {
        let c = Client::default();
        let near_5 = predicted(
            &ap(-52, Band::G5, Phy::Ac, 80, Some(10), Some(8)),
            c,
            0,
            None,
        );
        let far_5 = predicted(
            &ap(-76, Band::G5, Phy::Ac, 80, Some(10), Some(8)),
            c,
            0,
            None,
        );
        let near_24 = predicted(
            &ap(-50, Band::G2, Phy::N, 20, Some(10), Some(8)),
            c,
            0,
            None,
        );
        let busy_5 = predicted(
            &ap(-52, Band::G5, Phy::Ac, 80, Some(85), Some(70)),
            c,
            0,
            None,
        );
        assert!(near_5.score > far_5.score + 15.0, "{near_5:?} {far_5:?}");
        assert!(
            near_5.score > near_24.score + 10.0,
            "{near_5:?} {near_24:?}"
        );
        assert!(near_5.score > busy_5.score + 10.0, "{near_5:?} {busy_5:?}");
        assert!(near_5.mbps > 200.0);
    }

    #[test]
    fn client_limits_the_prediction() {
        let wifi6 = ap(-50, Band::G5, Phy::Ax, 160, Some(5), Some(1));
        let old = Client {
            phy: Phy::N,
            streams: 1,
            max_width: 40,
            has_6ghz: false,
        };
        let p_old = predicted(&wifi6, old, 0, None);
        let p_new = predicted(&wifi6, Client::from_link(Phy::Ax, Band::G5), 0, None);
        assert!(
            p_old.mbps < 100.0 && p_new.mbps > 400.0,
            "{p_old:?} {p_new:?}"
        );
    }

    #[test]
    fn history_pulls_the_prediction() {
        let a = ap(-55, Band::G5, Phy::Ac, 80, Some(20), Some(10));
        let plain = predicted(&a, Client::default(), 0, None);
        let bad = predicted(&a, Client::default(), 0, Some(10.0));
        assert!(bad.score < plain.score - 15.0);
        assert!(bad.confidence > plain.confidence);
    }
}
