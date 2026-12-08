use std::{
    fmt::Write,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use crate::{
    engine::{describe, fmt_mbps, fmt_ms, fmt_score, Command, Engine, Snapshot, TaskKind},
    settings::Mode,
    updates::{self, Update},
    util,
};

pub const TABS: [&str; 6] = [
    "Overview",
    "Wi-Fi",
    "Interfaces",
    "Diagnostics",
    "History",
    "Settings",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Scan,
    Location,
    Speed,
    Find,
    Connect(crate::model::Mac),
    Cancel,
    #[cfg_attr(windows, allow(dead_code))]
    Mode,
    #[cfg_attr(windows, allow(dead_code))]
    Auto,
    Other,
    Tray,
    Startup,
    Update,
    Release,
    /// Download, verify and run the newer release.
    Install,
    SetMode(Mode),
    Notifications,
    RespectVpn,
    RespectCalls,
    Website,
}

#[cfg_attr(windows, allow(dead_code))]
pub struct Button(pub String, pub Action);

#[cfg_attr(windows, allow(dead_code))]
pub struct View {
    pub heading: String,
    pub body: String,
    pub buttons: Vec<Button>,
}

pub struct Controller {
    pub engine: Engine,
    pub tab: usize,
    pub snapshot: Snapshot,
    seen: u64,
    last_check: Option<Instant>,
    checking: Option<Receiver<Result<Option<Update>, String>>>,
    update: Option<Update>,
    update_status: String,
    pub update_notice: Option<String>,
    pub message: Option<String>,
    installing: Option<Receiver<Result<(), String>>>,
    /// The update installer is running; the window should exit.
    pub quit_requested: bool,
    /// Sample data for screenshots (`NETPILOT_DEMO=1`).
    demo: bool,
}

impl Controller {
    pub fn new(visible: bool, smoke: bool) -> Self {
        let engine = Engine::start();
        engine.send(Command::Visible(visible));
        let mut controller = Self {
            engine,
            tab: 0,
            snapshot: Snapshot::default(),
            seen: 0,
            last_check: None,
            checking: None,
            update: None,
            update_status: String::new(),
            update_notice: None,
            message: None,
            installing: None,
            quit_requested: false,
            demo: std::env::var_os("NETPILOT_DEMO").is_some(),
        };
        if controller.demo {
            controller.snapshot = super::demo::snapshot();
            controller.update_status = format!("NetPilot {} is up to date.", updates::CURRENT);
        }
        if !smoke && !controller.demo {
            controller.check_update();
        }
        controller
    }

    pub fn poll(&mut self, smoke: bool) -> bool {
        let mut changed = false;
        if let Some(s) = self.engine.snapshot_since(&mut self.seen) {
            if !self.demo {
                self.snapshot = s;
                changed = true;
            }
        }
        if let Some(result) = self.installing.as_ref().and_then(|r| match r.try_recv() {
            Ok(value) => Some(value),
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("The installer was interrupted.".into()))
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }) {
            self.installing = None;
            match result {
                Ok(()) => self.quit_requested = true,
                Err(e) => {
                    self.update_status = format!("Update failed: {e}");
                    self.message = Some(self.update_status.clone());
                }
            }
            changed = true;
        }
        if let Some(result) = self.checking.as_ref().and_then(|r| match r.try_recv() {
            Ok(value) => Some(value),
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("Update check was interrupted.".into()))
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }) {
            self.checking = None;
            self.update_status = match result {
                Ok(Some(u)) => {
                    let message = format!("NetPilot {} is available.", u.version);
                    if self.update.as_ref() != Some(&u) {
                        self.update_notice = Some(message.clone());
                    }
                    self.update = Some(u);
                    message
                }
                Ok(None) => {
                    self.update = None;
                    format!("NetPilot {} is up to date.", updates::CURRENT)
                }
                Err(e) => format!("Update check failed: {e}"),
            };
            changed = true;
        }
        if !smoke
            && !self.demo
            && self
                .last_check
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(updates::CHECK_EVERY_SECS))
        {
            self.check_update();
            changed = true;
        }
        changed
    }

    fn check_update(&mut self) {
        if self.checking.is_some() {
            return;
        }
        self.last_check = Some(Instant::now());
        self.update_status = "Checking GitHub Releases…".into();
        let (tx, rx) = mpsc::channel();
        self.checking = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(updates::check());
        });
    }

    pub fn update(&self) -> Option<&Update> {
        self.update.as_ref()
    }

    pub fn update_status(&self) -> &str {
        &self.update_status
    }

    pub fn checking_update(&self) -> bool {
        self.checking.is_some()
    }

    pub fn installing(&self) -> bool {
        self.installing.is_some()
    }

    fn install(&mut self) {
        let Some(update) = self.update.clone() else {
            return;
        };
        if self.installing.is_some() {
            return;
        }
        if update.download.is_none() || update.sha256.is_none() {
            crate::sys::open_url(&update.page);
            return;
        }
        self.update_status = format!("Downloading NetPilot {}…", update.version);
        let (tx, rx) = mpsc::channel();
        self.installing = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(crate::sys::install_update(&update));
        });
    }

    pub fn confirmation(&self, action: Action) -> Option<String> {
        match action {
            Action::Speed => Some("Run a download and upload test against Cloudflare? It can use substantial data.".into()),
            Action::Find => Some("Temporarily switch between eligible saved access points and measure download speed? This can interrupt your connection and use substantial data.".into()),
            Action::Connect(mac) => self.snapshot.ranked.iter().find(|c| c.bss.bssid == mac)
                .map(|c| format!("Switch to {} ({})? Your connection may briefly drop.", describe(&c.bss), mac.masked())),
            Action::Install => self.update.as_ref().map(|u| format!("Download NetPilot {} from GitHub, verify its checksum, then install it and restart?", u.version)),
            Action::SetMode(Mode::Auto) | Action::Auto if self.snapshot.settings.mode != Mode::Auto => Some("Allow NetPilot to switch access points automatically on the currently connected saved Wi-Fi profile? Only enable this on networks where you have permission.".into()),
            _ => None,
        }
    }

    pub fn act(&mut self, action: Action) {
        let mut settings = self.snapshot.settings.clone();
        let command = match action {
            Action::Scan => Command::Scan,
            Action::Speed => Command::SpeedTest,
            Action::Find => Command::FindFastest,
            Action::Connect(mac) => Command::Connect(mac),
            Action::Cancel => Command::Cancel,
            Action::Location => {
                crate::sys::open_location_settings();
                return;
            }
            Action::Update => {
                self.check_update();
                return;
            }
            Action::Install => {
                self.install();
                return;
            }
            Action::Website => {
                crate::sys::open_url(&format!("https://github.com/{}", updates::REPOSITORY));
                return;
            }
            Action::SetMode(mode) => {
                if mode == Mode::Auto {
                    match self
                        .snapshot
                        .link
                        .as_ref()
                        .filter(|l| !l.profile.is_empty())
                    {
                        Some(link) => settings.auto_profile = Some(link.profile.clone()),
                        None => {
                            self.message =
                                Some("Connect to a saved Wi-Fi network to enable Auto.".into());
                            return;
                        }
                    }
                } else {
                    settings.auto_profile = None;
                }
                settings.mode = mode;
                Command::Settings(settings)
            }
            Action::Notifications => {
                settings.notifications = !settings.notifications;
                Command::Settings(settings)
            }
            Action::RespectVpn => {
                settings.respect_vpn = !settings.respect_vpn;
                Command::Settings(settings)
            }
            Action::RespectCalls => {
                settings.respect_calls = !settings.respect_calls;
                Command::Settings(settings)
            }
            Action::Release => {
                if let Some(update) = &self.update {
                    crate::sys::open_url(&update.page);
                }
                return;
            }
            Action::Startup => {
                let on = !crate::sys::autostart();
                self.message = Some(match crate::sys::set_autostart(on) {
                    Ok(()) if on => "NetPilot will start when you sign in.".into(),
                    Ok(()) => "NetPilot will no longer start when you sign in.".into(),
                    Err(e) => e,
                });
                return;
            }
            Action::Mode => {
                settings.mode = if settings.mode == Mode::Watch {
                    Mode::Suggest
                } else {
                    Mode::Watch
                };
                settings.auto_profile = None;
                Command::Settings(settings)
            }
            Action::Auto => {
                if settings.mode == Mode::Auto {
                    settings.mode = Mode::Suggest;
                    settings.auto_profile = None;
                } else if let Some(link) = self
                    .snapshot
                    .link
                    .as_ref()
                    .filter(|l| !l.profile.is_empty())
                {
                    settings.mode = Mode::Auto;
                    settings.auto_profile = Some(link.profile.clone());
                }
                Command::Settings(settings)
            }
            Action::Other => {
                settings.other_networks = !settings.other_networks;
                Command::Settings(settings)
            }
            Action::Tray => {
                settings.close_to_tray = !settings.close_to_tray;
                Command::Settings(settings)
            }
        };
        if self.demo {
            if let Command::Settings(settings) = command {
                self.snapshot.settings = settings;
            }
            return;
        }
        self.engine.send(command);
    }

    #[cfg_attr(windows, allow(dead_code))]
    pub fn view(&self) -> View {
        let s = &self.snapshot;
        let mut body = String::new();
        let mut buttons = Vec::new();
        let mut add = |label: &str, action| buttons.push(Button(label.into(), action));
        if let Some(task) = &s.task {
            let _ = writeln!(body, "{}\n", task.text);
        }
        match self.tab {
            0 => {
                let network = s
                    .link
                    .as_ref()
                    .map(|l| l.ssid.as_str())
                    .or_else(|| s.primary().map(|a| a.name.as_str()))
                    .unwrap_or("Waiting for a connection");
                let _ = writeln!(body, "{network}\n\nQuality       {} / 100\nInternet RTT  {}\nGateway RTT   {}\nJitter        {}\nDNS           {}\nProbe loss    {}\n",
                    fmt_score(s.score.map(|p| p.value)), fmt_ms(s.internet_ms), fmt_ms(s.gateway_ms), fmt_ms(s.jitter_ms), fmt_ms(s.dns_ms),
                    s.loss_pct.map(|x| format!("{x:.0}%")).unwrap_or_else(|| "—".into()));
                let _ = writeln!(
                    body,
                    "Live traffic  ↓ {}  ↑ {}",
                    fmt_mbps(s.rx_bps.map(|x| x / 1e6)),
                    fmt_mbps(s.tx_bps.map(|x| x / 1e6))
                );
                if let Some(l) = &s.link {
                    let _ = writeln!(
                        body,
                        "Wi-Fi link    ↓ {}  ↑ {}\n{} · {} · {}",
                        fmt_mbps(l.rx_mbps),
                        fmt_mbps(l.tx_mbps),
                        l.band.label(),
                        l.phy.label(),
                        l.rssi
                            .map(|r| format!("{r} dBm"))
                            .unwrap_or_else(|| "Signal unavailable".into())
                    );
                }
                if let Some(test) = s.speeds.last() {
                    let _ = writeln!(
                        body,
                        "\nLast speed test ({}, {})\n↓ {}  ↑ {}  ·  {}",
                        test.network,
                        util::age(test.at),
                        fmt_mbps(test.down_mbps),
                        fmt_mbps(test.up_mbps),
                        fmt_ms(test.ping_ms)
                    );
                }
                if s.task.is_none() {
                    add("Run speed test", Action::Speed);
                }
                if !s.history.is_empty() {
                    let trend: String = s
                        .history
                        .iter()
                        .rev()
                        .take(32)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .map(|p| {
                            p.score.map_or('·', |n| {
                                ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█']
                                    [(n.clamp(0.0, 100.0) * 0.079) as usize]
                            })
                        })
                        .collect();
                    let _ = writeln!(body, "\nRecent quality  {trend}");
                }
            }
            1 => {
                let _ = writeln!(body, "{}\n", s.pilot);
                if let Some(block) = &s.block {
                    let _ = writeln!(body, "Switching paused: {}\n", block.label());
                }
                if s.scanning {
                    let _ = writeln!(body, "Scanning…\n");
                }
                if let Some(e) = s.scan_error.as_ref().or(s.wifi_error.as_ref()) {
                    let _ = writeln!(body, "{e}\n");
                    if *e == crate::model::NetError::Location {
                        add("Location settings", Action::Location);
                    }
                }
                if !s.scanning && s.task.is_none() {
                    add("Scan", Action::Scan);
                }
                let _ = writeln!(body, "Access points · predicted ranking\n");
                for c in &s.ranked {
                    let state = if c.current {
                        "Connected"
                    } else if !crate::sys::can_switch() {
                        "View only"
                    } else if c.eligible {
                        "Eligible"
                    } else {
                        c.why_not.as_deref().unwrap_or("View only")
                    };
                    let _ = writeln!(
                        body,
                        "{:>3.0}/100  {} · {} · {}",
                        c.prediction.score,
                        describe(&c.bss),
                        c.bss.bssid.masked(),
                        state
                    );
                }
                if s.ranked.is_empty() {
                    let _ = writeln!(body, "No access points available.");
                }
                if crate::sys::can_switch()
                    && s.task.is_none()
                    && !s.scanning
                    && s.block.is_none()
                    && s.primary()
                        .is_some_and(|a| a.kind == crate::model::Kind::Wifi)
                    && s.link.as_ref().is_some_and(|l| !l.profile.is_empty())
                {
                    if let Some(c) = s
                        .suggestion
                        .as_ref()
                        .or_else(|| s.ranked.iter().find(|c| c.eligible))
                    {
                        add("Try top candidate", Action::Connect(c.bss.bssid));
                        add("Find fastest", Action::Find);
                    }
                } else if !crate::sys::can_switch() {
                    let _ = writeln!(body, "\nmacOS manages association. NetPilot ranks visible access points and monitors your current network.");
                }
                if !s.trials.is_empty() {
                    let _ = writeln!(body, "\nMeasured trials");
                    for t in &s.trials {
                        let _ = writeln!(
                            body,
                            "{} {} · {} · {} · {} {}",
                            if t.winner { "✓" } else { " " },
                            t.ssid,
                            t.bssid.masked(),
                            fmt_mbps(t.down_mbps),
                            fmt_ms(t.ping_ms),
                            t.note
                        );
                    }
                }
            }
            2 => {
                for a in &s.adapters {
                    let _ = writeln!(
                        body,
                        "{} · {} · {}{}\n   IPv4: {}   IPv6 addresses: {}\n   Router: {}\n",
                        a.name,
                        a.kind.label(),
                        if a.up { "Up" } else { "Down" },
                        if a.primary { " · Default route" } else { "" },
                        a.ipv4.join(", "),
                        a.ipv6,
                        a.gateways
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
            }
            3 => {
                if s.findings.is_empty() {
                    let _ = writeln!(body, "Collecting evidence…");
                }
                for f in &s.findings {
                    let _ = writeln!(
                        body,
                        "{} · {} · {}% confidence\n{}\n{}\n",
                        f.level.label(),
                        f.title,
                        f.confidence,
                        f.evidence,
                        f.advice
                    );
                }
            }
            4 => {
                if s.events.is_empty() {
                    let _ = writeln!(
                        body,
                        "Activity will appear after speed tests, suggestions or Wi-Fi changes."
                    );
                }
                for event in s.events.iter().rev() {
                    let _ = writeln!(
                        body,
                        "{} · {}\n",
                        util::age(event.at),
                        event.text.replace('\n', " ")
                    );
                }
            }
            _ => {
                let _ = writeln!(body, "NetPilot {}\n{}\n\nMode: {:?}{}\nOther saved networks: {}\nKeep running after closing the window: {}\n",
                    updates::CURRENT, self.update_status, s.settings.mode,
                    s.settings.auto_profile.as_ref().map(|p| format!(" · {p}")).unwrap_or_default(),
                    s.settings.other_networks, s.settings.close_to_tray);
                if crate::sys::can_switch() {
                    add(
                        if s.settings.mode == Mode::Watch {
                            "Suggest"
                        } else {
                            "Watch only"
                        },
                        Action::Mode,
                    );
                    if s.settings.mode == Mode::Auto
                        || s.link.as_ref().is_some_and(|l| !l.profile.is_empty())
                    {
                        add(
                            if s.settings.mode == Mode::Auto {
                                "Disable auto"
                            } else {
                                "Auto on this Wi-Fi"
                            },
                            Action::Auto,
                        );
                    }
                    add(
                        if s.settings.other_networks {
                            "Current Wi-Fi only"
                        } else {
                            "Allow other Wi-Fi"
                        },
                        Action::Other,
                    );
                }
                add(
                    if s.settings.close_to_tray {
                        "Quit on close"
                    } else {
                        "Keep in tray"
                    },
                    Action::Tray,
                );
                add("Toggle login start", Action::Startup);
                add(
                    if self.update.is_some() {
                        "Open release"
                    } else {
                        "Check for updates"
                    },
                    if self.update.is_some() {
                        Action::Release
                    } else {
                        Action::Update
                    },
                );
                if let Some(message) = &self.message {
                    let _ = writeln!(body, "{message}");
                }
            }
        }
        if s.task.as_ref().is_some_and(|t| t.kind != TaskKind::Switch) {
            add("Cancel test", Action::Cancel);
        }
        View {
            heading: TABS[self.tab].into(),
            body,
            buttons,
        }
    }
}
