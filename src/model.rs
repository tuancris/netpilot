//! Plain data shared by every layer. The platform backends fill these in;
//! nothing here talks to the operating system.

use std::{fmt, net::IpAddr};

use serde::{Deserialize, Serialize};

use crate::i18n::tr;

/// A 48-bit access point address.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct Mac(pub [u8; 6]);

impl Mac {
    pub fn is_zero(&self) -> bool {
        self.0 == [0; 6]
    }

    pub fn parse(text: &str) -> Option<Mac> {
        let mut out = [0u8; 6];
        let parts: Vec<&str> = text.trim().split([':', '-']).collect();
        if parts.len() != 6 {
            return None;
        }
        for (slot, part) in out.iter_mut().zip(parts) {
            if part.len() != 2 {
                return None;
            }
            *slot = u8::from_str_radix(part, 16).ok()?;
        }
        Some(Mac(out))
    }

    /// `c0:74:ad:••:••:ca`: enough to tell access points apart in a shared report.
    pub fn masked(&self) -> String {
        let b = self.0;
        format!("{:02x}:{:02x}:{:02x}:••:••:{:02x}", b[0], b[1], b[2], b[5])
    }
}

impl fmt::Display for Mac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = self.0;
        write!(
            f,
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            b[0], b[1], b[2], b[3], b[4], b[5]
        )
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Band {
    #[default]
    Unknown,
    G2,
    G5,
    G6,
}

impl Band {
    pub fn from_mhz(mhz: u32) -> Band {
        match mhz {
            2400..=2500 => Band::G2,
            5925..=7125 => Band::G6,
            4900..=5924 => Band::G5,
            _ => Band::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Band::G2 => "2.4 GHz",
            Band::G5 => "5 GHz",
            Band::G6 => "6 GHz",
            Band::Unknown => "?",
        }
    }
}

pub fn channel_from_mhz(mhz: u32) -> Option<u32> {
    match mhz {
        2484 => Some(14),
        2412..=2472 => Some((mhz - 2407) / 5),
        5955..=7115 => Some((mhz - 5950) / 5),
        5000..=5900 => Some((mhz - 5000) / 5),
        _ => None,
    }
}

/// 802.11 generation, oldest first so `Ord` means "newer".
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Phy {
    #[default]
    Unknown,
    Legacy,
    /// Wi-Fi 4
    N,
    /// Wi-Fi 5
    Ac,
    /// Wi-Fi 6 / 6E
    Ax,
    /// Wi-Fi 7
    Be,
}

impl Phy {
    pub fn label(self) -> &'static str {
        match self {
            Phy::Unknown => "?",
            Phy::Legacy => "802.11a/b/g",
            Phy::N => "Wi-Fi 4",
            Phy::Ac => "Wi-Fi 5",
            Phy::Ax => "Wi-Fi 6",
            Phy::Be => "Wi-Fi 7",
        }
    }
}

/// The Wi-Fi association right now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Link {
    pub ssid: String,
    pub bssid: Mac,
    /// Saved profile used for this connection (Windows) or empty.
    pub profile: String,
    pub rssi: Option<i32>,
    /// 0..=100 as reported by the OS.
    pub quality: Option<u32>,
    pub channel: Option<u32>,
    pub band: Band,
    pub phy: Phy,
    pub rx_mbps: Option<f64>,
    pub tx_mbps: Option<f64>,
    pub security: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Wifi,
    Ethernet,
    Vpn,
    Cellular,
    #[default]
    Other,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Wifi => "Wi-Fi",
            Kind::Ethernet => "Ethernet",
            Kind::Vpn => "VPN",
            Kind::Cellular => tr!("Cellular", "Di động"),
            Kind::Other => tr!("Other", "Khác"),
        }
    }
}

/// A network adapter with an IP configuration.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Adapter {
    pub id: String,
    pub name: String,
    pub description: String,
    pub kind: Kind,
    pub up: bool,
    pub ipv4: Vec<String>,
    pub ipv6: usize,
    pub gateways: Vec<IpAddr>,
    pub dns: Vec<IpAddr>,
    pub link_bps: Option<u64>,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    /// Carries the default route (the traffic to the Internet).
    pub primary: bool,
    /// Address was self-assigned (169.254.x.x): DHCP failed.
    pub autoconfig: bool,
}

/// One access point seen in a scan.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bss {
    pub ssid: String,
    pub bssid: Mac,
    pub rssi: i32,
    pub mhz: u32,
    pub channel: Option<u32>,
    pub band: Band,
    pub phy: Phy,
    /// Widest channel the AP is operating on, in MHz.
    pub width: u16,
    pub streams: u8,
    /// Highest PHY rate the AP advertises, in Mbit/s.
    pub max_mbps: f64,
    /// From the BSS Load element when the AP publishes it.
    pub stations: Option<u16>,
    /// Share of airtime the AP measured as busy, 0..=100.
    pub busy_pct: Option<u8>,
    pub secure: bool,
    /// Name of the saved profile that can join this network, if any.
    pub profile: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetError {
    /// No Wi-Fi adapter or the radio is off.
    NoWifi,
    /// The OS hides Wi-Fi details until the app gets Location access.
    Location,
    Unsupported,
    Timeout,
    Failed(String),
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::NoWifi => f.write_str(tr!(
                "No Wi-Fi adapter is turned on",
                "Không có card Wi-Fi nào đang bật"
            )),
            NetError::Location => f.write_str(tr!(
                "Wi-Fi details need Location access",
                "Cần bật quyền Vị trí để đọc thông tin Wi-Fi"
            )),
            NetError::Unsupported => f.write_str(tr!(
                "Not supported on this system",
                "Hệ thống này không hỗ trợ"
            )),
            NetError::Timeout => f.write_str(tr!("Timed out", "Hết thời gian chờ")),
            NetError::Failed(text) => f.write_str(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_round_trip() {
        let mac = Mac::parse("C0-74-AD-4B-59-CA").unwrap();
        assert_eq!(mac.to_string(), "c0:74:ad:4b:59:ca");
        assert_eq!(mac.masked(), "c0:74:ad:••:••:ca");
        assert!(Mac::parse("c0:74:ad").is_none());
        assert!(Mac::parse("zz:74:ad:4b:59:ca").is_none());
    }

    #[test]
    fn channels() {
        assert_eq!(channel_from_mhz(2412), Some(1));
        assert_eq!(channel_from_mhz(2437), Some(6));
        assert_eq!(channel_from_mhz(5180), Some(36));
        assert_eq!(channel_from_mhz(5955), Some(1));
        assert_eq!(Band::from_mhz(5180), Band::G5);
        assert_eq!(Band::from_mhz(6115), Band::G6);
    }
}
