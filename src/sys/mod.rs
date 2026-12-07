//! Operating-system services. `windows.rs` and `macos.rs` provide the same
//! functions with the same signatures:
//!
//! | Function | Purpose |
//! | --- | --- |
//! | `adapters() -> Vec<Adapter>` | IP configuration, counters, default route |
//! | `wifi_link() -> Result<Option<Link>, NetError>` | current association (`Ok(None)`: radio on, not connected) |
//! | `scan(fresh: bool) -> Result<Vec<Bss>, NetError>` | visible access points; `fresh` triggers a scan and waits for it (up to ~6 s) |
//! | `connect(ssid, profile, bssid) -> Result<(), NetError>` | ask the OS to join a saved network, preferably that BSSID |
//! | `ping(ip, timeout) -> Option<f64>` | one ICMP echo, milliseconds |
//! | `http_download(url, deadline, counter)` / `http_upload(url, deadline, counter)` | speed test transfers; add bytes to `counter` as they move |
//! | `autostart()`, `set_autostart(bool)` | start with the OS session (in the tray) |
//! | `open_location_settings()` | the OS page where Location access is granted |
//! | `http_get`, `is_installed`, `install_update`, `cleanup_after_update` | updates |
//! | `prefers_vietnamese`, `default_data_dir`, `open_url` | misc |

use std::path::PathBuf;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use self::macos::*;

/// Where NetPilot keeps its files. `NETPILOT_DATA_DIR` overrides it (used by tests).
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("NETPILOT_DATA_DIR") {
        return PathBuf::from(dir);
    }
    default_data_dir()
}

/// Names of VPN and tunnel software as they appear in adapter descriptions.
pub const VPN_HINTS: &[&str] = &[
    "vpn",
    "wireguard",
    "openvpn",
    "tap-windows",
    "tap-win32",
    "wintun",
    "anyconnect",
    "fortinet",
    "forticlient",
    "globalprotect",
    "pangp",
    "juniper",
    "pulse secure",
    "zscaler",
    "nordlynx",
    "expressvpn",
    "surfshark",
    "proton",
    "warp",
    "cloudflare",
    "tailscale",
    "zerotier",
    "ipsec",
    "l2tp",
    "pptp",
    "sstp",
    "utun",
    "ppp",
    "ipsec",
];

pub fn looks_like_vpn(name: &str) -> bool {
    let n = name.to_lowercase();
    VPN_HINTS.iter().any(|h| n.contains(h))
}
