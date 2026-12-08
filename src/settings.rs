//! User settings, stored as `settings.json` in the data folder.

use std::{fs, path::PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Only show measurements and suggestions.
    Watch,
    /// Notify when a clearly faster access point is in range; one click switches.
    #[default]
    Suggest,
    /// Switch on its own, verify, and roll back if the new AP is not better.
    Auto,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    /// Follow the operating system.
    #[default]
    System,
    English,
    Vietnamese,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    pub language: Language,
    /// Also move between different saved networks (different names), not
    /// only between access points of the current network. Networks that look
    /// like a phone hotspot are never chosen automatically.
    ///
    /// Stored under a new key: v0.2 kept a different, off-by-default option
    /// under `other_networks`, which is ignored now.
    #[serde(rename = "switch_networks")]
    pub other_networks: bool,
    /// Keep running in the notification area when the window is closed.
    pub close_to_tray: bool,
    pub notifications: bool,
    /// Do not switch while a VPN carries the Internet traffic (holds the
    /// default route). Mesh tools such as Tailscale or ZeroTier that only
    /// reach private addresses never pause switching.
    pub respect_vpn: bool,
    /// Do not switch during sustained two-way traffic (calls, streaming).
    pub respect_calls: bool,
    /// TCP probe targets (`ip` or `ip:port`).
    pub targets: Vec<String>,
    /// Seconds between probe rounds while the window is open.
    pub interval: u64,
    /// Minimum predicted gain, in score points, before suggesting a switch.
    pub min_gain: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mode: Mode::Suggest,
            language: Language::System,
            other_networks: true,
            close_to_tray: true,
            notifications: true,
            respect_vpn: true,
            respect_calls: true,
            targets: vec!["1.1.1.1:443".into(), "8.8.8.8:443".into()],
            interval: 3,
            min_gain: 15.0,
        }
    }
}

fn path() -> PathBuf {
    crate::sys::data_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Settings {
        let mut s: Settings = fs::read(path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if !crate::sys::can_switch() {
            s.mode = Mode::Watch;
        }
        s.interval = s.interval.clamp(1, 60);
        s.min_gain = s.min_gain.clamp(5.0, 50.0);
        if crate::probe::parse_targets(&s.targets).is_empty() {
            s.targets = Settings::default().targets;
        }
        crate::i18n::apply(s.language);
        s
    }

    pub fn save(&self) -> Result<(), String> {
        let p = path();
        if let Some(dir) = p.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = p.with_extension("json.tmp");
        fs::write(
            &tmp,
            serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        fs::rename(&tmp, &p).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_turn_on_network_switching() {
        let old = r#"{"mode":"Auto","auto_profile":"Office","other_networks":false}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(s.mode, Mode::Auto);
        assert!(s.other_networks);
        assert_eq!(s.language, Language::System);
    }
}
