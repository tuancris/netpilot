//! Reads the 802.11 information elements an access point puts in its beacons.
//!
//! Windows hands them over raw (`WLAN_BSS_ENTRY::ulIeOffset`); macOS exposes
//! them as `CWNetwork.informationElementData`. From them we learn what the AP
//! can do (Wi-Fi generation, channel width, spatial streams, so its top
//! speed) and, when it publishes a BSS Load element, how many devices are
//! attached and how busy the channel is. That is what lets NetPilot rank
//! access points before connecting to them.

use crate::model::Phy;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Elements {
    pub phy: Phy,
    pub width: u16,
    pub streams: u8,
    pub max_mbps: f64,
    pub stations: Option<u16>,
    pub busy_pct: Option<u8>,
}

const SUPPORTED_RATES: u8 = 1;
const BSS_LOAD: u8 = 11;
const HT_CAPS: u8 = 45;
const EXT_RATES: u8 = 50;
const HT_OPERATION: u8 = 61;
const VHT_CAPS: u8 = 191;
const VHT_OPERATION: u8 = 192;
const EXTENSION: u8 = 255;
const EXT_HE_CAPS: u8 = 35;
const EXT_HE_OPERATION: u8 = 36;
const EXT_EHT_CAPS: u8 = 108;

/// Iterates `(id, body)` pairs and stops at the first malformed element.
fn elements(data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut rest = data;
    std::iter::from_fn(move || {
        if rest.len() < 2 {
            return None;
        }
        let (id, len) = (rest[0], rest[1] as usize);
        if rest.len() < 2 + len {
            return None;
        }
        let body = &rest[2..2 + len];
        rest = &rest[2 + len..];
        Some((id, body))
    })
}

/// Number of spatial streams in a VHT/HE MCS map (2 bits per stream, 3 = unsupported).
fn streams_in_map(map: u16) -> (u8, u8) {
    let mut streams = 0;
    let mut best = 0;
    for nss in 0..8 {
        let code = ((map >> (nss * 2)) & 3) as u8;
        if code != 3 {
            streams = nss as u8 + 1;
            best = best.max(code);
        }
    }
    (streams, best)
}

/// Per-stream PHY rate in Mbit/s with the short guard interval.
pub fn stream_rate(phy: Phy, width: u16, top_mcs: u8) -> f64 {
    match phy {
        Phy::Be | Phy::Ax => {
            // HE MCS 11 / 9 / 7, 0.8 µs GI. EHT is treated as HE here: 4096-QAM
            // rarely survives real distances and 320 MHz clients are rare.
            let base = match width {
                w if w >= 160 => 1201.0,
                80 => 600.5,
                40 => 286.8,
                _ => 143.4,
            };
            base * match top_mcs {
                2 => 1.0,
                1 => 0.8,
                _ => 0.6,
            }
        }
        Phy::Ac => {
            let base = match width {
                w if w >= 160 => 866.7,
                80 => 433.3,
                40 => 200.0,
                _ => 86.7,
            };
            base * match top_mcs {
                2 => 1.0,
                1 => 0.9,
                _ => 0.75,
            }
        }
        Phy::N => {
            if width >= 40 {
                150.0
            } else {
                72.2
            }
        }
        Phy::Legacy | Phy::Unknown => 54.0,
    }
}

pub fn parse(data: &[u8], is_2ghz: bool) -> Elements {
    let mut out = Elements::default();
    let mut legacy_max = 0.0f64;
    let mut ht = false;
    let mut ht_streams = 0u8;
    let mut ht_40 = false;
    let mut vht = false;
    let mut vht_streams = 0u8;
    let mut vht_mcs = 0u8;
    let mut vht_width = 0u16;
    let mut he = false;
    let mut he_streams = 0u8;
    let mut he_mcs = 0u8;
    let mut he_width_caps = 0u8;
    let mut he_6ghz_width = 0u16;
    let mut eht = false;

    for (id, body) in elements(data) {
        match id {
            SUPPORTED_RATES | EXT_RATES => {
                for &rate in body {
                    legacy_max = legacy_max.max(f64::from(rate & 0x7f) / 2.0);
                }
            }
            BSS_LOAD if body.len() >= 5 => {
                out.stations = Some(u16::from_le_bytes([body[0], body[1]]));
                out.busy_pct = Some(((u32::from(body[2]) * 100 + 127) / 255) as u8);
            }
            HT_CAPS if body.len() >= 7 => {
                ht = true;
                ht_streams = body[3..7].iter().filter(|&&b| b != 0).count() as u8;
            }
            HT_OPERATION if body.len() >= 2 => {
                // Secondary channel offset set and "any width" allowed.
                ht_40 = body[1] & 0x03 != 0 && body[1] & 0x04 != 0;
            }
            VHT_CAPS if body.len() >= 6 => {
                vht = true;
                let (streams, mcs) = streams_in_map(u16::from_le_bytes([body[4], body[5]]));
                vht_streams = streams;
                vht_mcs = mcs;
            }
            VHT_OPERATION if body.len() >= 3 => {
                vht_width = match body[0] {
                    1 if body[2] != 0 => 160,
                    1 => 80,
                    2 | 3 => 160,
                    _ => 0,
                };
            }
            EXTENSION if !body.is_empty() => match body[0] {
                EXT_HE_CAPS if body.len() >= 1 + 6 + 11 + 2 => {
                    he = true;
                    he_width_caps = body[7];
                    let map = u16::from_le_bytes([body[18], body[19]]);
                    let (streams, mcs) = streams_in_map(map);
                    he_streams = streams;
                    he_mcs = mcs;
                }
                EXT_HE_OPERATION if body.len() >= 7 => {
                    // 6 GHz Operation Information present: width in its control field.
                    let params = u32::from_le_bytes([body[1], body[2], body[3], 0]);
                    let vht_info = params & (1 << 14) != 0;
                    let cohosted = params & (1 << 15) != 0;
                    let six = params & (1 << 17) != 0;
                    let mut offset = 1 + 3 + 3 + 2;
                    if vht_info {
                        offset += 3;
                    }
                    if cohosted {
                        offset += 1;
                    }
                    if six && body.len() > offset + 1 {
                        he_6ghz_width = match body[offset + 1] & 0x03 {
                            3 => 160,
                            2 => 80,
                            1 => 40,
                            _ => 20,
                        };
                    }
                }
                EXT_EHT_CAPS => eht = true,
                _ => {}
            },
            _ => {}
        }
    }

    let ht_width = if ht_40 { 40 } else { 20 };
    if he {
        out.phy = if eht { Phy::Be } else { Phy::Ax };
        out.streams = he_streams.max(1);
        out.width = if he_6ghz_width != 0 {
            he_6ghz_width
        } else if is_2ghz {
            ht_width
        } else if vht_width != 0 {
            vht_width
        } else if he_width_caps & 0x08 != 0 && !is_2ghz {
            // Supports 160 MHz but does not say it uses it: assume 80.
            80
        } else if he_width_caps & 0x04 != 0 {
            80
        } else {
            ht_width
        };
        out.max_mbps = stream_rate(out.phy, out.width, he_mcs) * f64::from(out.streams);
    } else if vht && !is_2ghz {
        out.phy = Phy::Ac;
        out.streams = vht_streams.max(1);
        out.width = if vht_width != 0 { vht_width } else { ht_width };
        out.max_mbps = stream_rate(Phy::Ac, out.width, vht_mcs) * f64::from(out.streams);
    } else if ht {
        out.phy = Phy::N;
        out.streams = ht_streams.clamp(1, 4);
        out.width = ht_width;
        out.max_mbps = stream_rate(Phy::N, out.width, 0) * f64::from(out.streams);
    } else {
        out.phy = if legacy_max > 0.0 {
            Phy::Legacy
        } else {
            Phy::Unknown
        };
        out.streams = 1;
        out.width = 20;
        out.max_mbps = if legacy_max > 0.0 { legacy_max } else { 54.0 };
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn element(id: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![id, body.len() as u8];
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn wifi5_two_streams_80mhz_with_load() {
        let mut ies = element(
            SUPPORTED_RATES,
            &[0x8c, 0x12, 0x98, 0x24, 0xb0, 0x48, 0x60, 0x6c],
        );
        ies.extend(element(BSS_LOAD, &[45, 0, 39, 0x12, 0x7a]));
        ies.extend(element(
            HT_CAPS,
            &[
                0xef, 0x09, 0x1b, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0,
            ],
        ));
        ies.extend(element(HT_OPERATION, &[36, 0x05, 0, 0, 0, 0]));
        // 2 streams MCS 0-9: 0b...1111_1010 -> 0xfffa
        ies.extend(element(
            VHT_CAPS,
            &[0x32, 0x00, 0x80, 0x03, 0xfa, 0xff, 0, 0, 0xfa, 0xff, 0, 0],
        ));
        ies.extend(element(VHT_OPERATION, &[1, 42, 0, 0, 0]));
        let e = parse(&ies, false);
        assert_eq!(e.phy, Phy::Ac);
        assert_eq!(e.width, 80);
        assert_eq!(e.streams, 2);
        assert!((e.max_mbps - 866.6).abs() < 1.0, "{}", e.max_mbps);
        assert_eq!(e.stations, Some(45));
        assert_eq!(e.busy_pct, Some(15));
    }

    #[test]
    fn wifi4_on_2ghz() {
        let mut ies = element(SUPPORTED_RATES, &[0x82, 0x84, 0x8b, 0x96]);
        ies.extend(element(
            HT_CAPS,
            &[
                0x2c, 0x01, 0x1b, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0,
            ],
        ));
        ies.extend(element(HT_OPERATION, &[6, 0x00, 0, 0, 0, 0]));
        let e = parse(&ies, true);
        assert_eq!(e.phy, Phy::N);
        assert_eq!((e.width, e.streams), (20, 1));
        assert!((e.max_mbps - 72.2).abs() < 0.1);
        assert_eq!(e.stations, None);
    }

    #[test]
    fn wifi6_he_caps() {
        let mut he = vec![EXT_HE_CAPS];
        he.extend([0u8; 6]); // MAC caps
        let mut phy = [0u8; 11];
        phy[0] = 0x04; // 40/80 MHz in 5 GHz
        he.extend(phy);
        he.extend([0xfa, 0xff, 0xfa, 0xff]); // 2 streams, MCS 0-11
        let mut ies = element(HT_CAPS, &[0; 26]);
        ies.extend(element(EXTENSION, &he));
        let e = parse(&ies, false);
        assert_eq!(e.phy, Phy::Ax);
        assert_eq!((e.width, e.streams), (80, 2));
        assert!((e.max_mbps - 1201.0).abs() < 1.0);
    }

    #[test]
    fn survives_garbage() {
        assert_eq!(parse(&[], false).phy, Phy::Unknown);
        let e = parse(&[45, 200, 1, 2], false);
        assert_eq!(e.phy, Phy::Unknown);
        let _ = parse(&[255, 1, 35], false);
    }
}
