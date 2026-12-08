use std::{
    fmt::Write,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use crate::{
    engine::{describe, fmt_mbps, fmt_ms, fmt_score, Command, Engine, Snapshot, TaskKind},
    i18n::tr,
    settings::{Language, Mode},
    updates::{self, Update},
    util,
};

/// Page names in the current interface language.
pub fn tabs() -> [&'static str; 6] {
    [
        tr!("Overview", "Tổng quan"),
        "Wi-Fi",
        tr!("Interfaces", "Card mạng"),
        tr!("Diagnostics", "Chẩn đoán"),
        tr!("History", "Lịch sử"),
        tr!("Settings", "Cài đặt"),
    ]
}

/// The choice after `current` in the language picker (System → English → Tiếng Việt).
#[cfg_attr(windows, allow(dead_code))]
pub fn next_language(current: Language) -> Language {
    match current {
        Language::System => Language::English,
        Language::English => Language::Vietnamese,
        Language::Vietnamese => Language::System,
    }
}

/// Name of a language choice, in the current interface language.
pub fn language_name(language: Language) -> &'static str {
    match language {
        Language::System => tr!("System", "Hệ thống"),
        Language::English => "English",
        Language::Vietnamese => "Tiếng Việt",
    }
}

fn up_to_date() -> String {
    tr!(
        format!("NetPilot {} is up to date.", updates::CURRENT),
        format!("NetPilot {} là bản mới nhất.", updates::CURRENT)
    )
}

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
    Language(Language),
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
            controller.update_status = up_to_date();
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
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(tr!(
                "The installer was interrupted.",
                "Trình cài đặt bị gián đoạn."
            )
            .into())),
            Err(mpsc::TryRecvError::Empty) => None,
        }) {
            self.installing = None;
            match result {
                Ok(()) => self.quit_requested = true,
                Err(e) => {
                    self.update_status =
                        format!("{} {e}", tr!("Update failed:", "Cập nhật thất bại:"));
                    self.message = Some(self.update_status.clone());
                }
            }
            changed = true;
        }
        if let Some(result) = self.checking.as_ref().and_then(|r| match r.try_recv() {
            Ok(value) => Some(value),
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(tr!(
                "Update check was interrupted.",
                "Kiểm tra cập nhật bị gián đoạn."
            )
            .into())),
            Err(mpsc::TryRecvError::Empty) => None,
        }) {
            self.checking = None;
            self.update_status = match result {
                Ok(Some(u)) => {
                    let message = tr!(
                        format!("NetPilot {} is available.", u.version),
                        format!("Đã có NetPilot {}.", u.version)
                    );
                    if self.update.as_ref() != Some(&u) {
                        self.update_notice = Some(message.clone());
                    }
                    self.update = Some(u);
                    message
                }
                Ok(None) => {
                    self.update = None;
                    up_to_date()
                }
                Err(e) => format!(
                    "{} {e}",
                    tr!("Update check failed:", "Kiểm tra cập nhật thất bại:")
                ),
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
        self.update_status = tr!(
            "Checking GitHub Releases…",
            "Đang kiểm tra GitHub Releases…"
        )
        .into();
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
        self.update_status = tr!(
            format!("Downloading NetPilot {}…", update.version),
            format!("Đang tải NetPilot {}…", update.version)
        );
        let (tx, rx) = mpsc::channel();
        self.installing = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(crate::sys::install_update(&update));
        });
    }

    pub fn confirmation(&self, action: Action) -> Option<String> {
        match action {
            Action::Speed => Some(tr!(
                "Run a download and upload test against Cloudflare? It can use substantial data.",
                "Đo tốc độ tải xuống và tải lên với Cloudflare? Việc này có thể dùng khá nhiều dữ liệu."
            ).into()),
            Action::Find => Some(tr!(
                "Temporarily switch between eligible saved access points and measure download speed? This can interrupt your connection and use substantial data.",
                "Tạm chuyển lần lượt qua các AP đã lưu phù hợp và đo tốc độ tải xuống? Kết nối có thể bị gián đoạn và dùng khá nhiều dữ liệu."
            ).into()),
            Action::Install => self.update.as_ref().map(|u| tr!(
                format!("Download NetPilot {} from GitHub, verify its checksum, then install it and restart?", u.version),
                format!("Tải NetPilot {} từ GitHub, kiểm tra checksum, rồi cài đặt và khởi động lại?", u.version)
            )),
            Action::SetMode(Mode::Auto) | Action::Auto if self.snapshot.settings.mode != Mode::Auto => Some(tr!(
                "Allow NetPilot to switch access points automatically on the currently connected saved Wi-Fi profile? Only enable this on networks where you have permission.",
                "Cho phép NetPilot tự động chuyển AP trên mạng Wi-Fi đã lưu đang kết nối? Chỉ bật tính năng này trên mạng bạn được phép sử dụng."
            ).into()),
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
                settings.mode = mode;
                Command::Settings(settings)
            }
            Action::Language(language) => {
                settings.language = language;
                crate::i18n::apply(language);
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
                    Ok(()) if on => tr!(
                        "NetPilot will start when you sign in.",
                        "NetPilot sẽ khởi động khi bạn đăng nhập."
                    )
                    .into(),
                    Ok(()) => tr!(
                        "NetPilot will no longer start when you sign in.",
                        "NetPilot sẽ không tự khởi động khi bạn đăng nhập nữa."
                    )
                    .into(),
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
                Command::Settings(settings)
            }
            Action::Auto => {
                settings.mode = if settings.mode == Mode::Auto {
                    Mode::Suggest
                } else {
                    Mode::Auto
                };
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
                if matches!(action, Action::Language(_)) {
                    // The sample data is written in the interface language.
                    self.snapshot = super::demo::snapshot();
                    self.update_status = up_to_date();
                }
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
                    .unwrap_or(tr!("Waiting for a connection", "Đang chờ kết nối"));
                let rows = tr!(
                    [
                        "Quality      ",
                        "Internet RTT ",
                        "Gateway RTT  ",
                        "Jitter       ",
                        "DNS          ",
                        "Probe loss   ",
                        "Live traffic ",
                        "Wi-Fi link   ",
                    ],
                    [
                        "Chất lượng   ",
                        "RTT Internet ",
                        "RTT router   ",
                        "Độ dao động  ",
                        "DNS          ",
                        "Mất gói      ",
                        "Lưu lượng    ",
                        "Liên kết Wi-Fi",
                    ]
                );
                let _ = writeln!(
                    body,
                    "{network}\n\n{} {} / 100\n{} {}\n{} {}\n{} {}\n{} {}\n{} {}\n",
                    rows[0],
                    fmt_score(s.score.map(|p| p.value)),
                    rows[1],
                    fmt_ms(s.internet_ms),
                    rows[2],
                    fmt_ms(s.gateway_ms),
                    rows[3],
                    fmt_ms(s.jitter_ms),
                    rows[4],
                    fmt_ms(s.dns_ms),
                    rows[5],
                    s.loss_pct
                        .map(|x| format!("{x:.0}%"))
                        .unwrap_or_else(|| "—".into())
                );
                let _ = writeln!(
                    body,
                    "{} ↓ {}  ↑ {}",
                    rows[6],
                    fmt_mbps(s.rx_bps.map(|x| x / 1e6)),
                    fmt_mbps(s.tx_bps.map(|x| x / 1e6))
                );
                if let Some(l) = &s.link {
                    let _ = writeln!(
                        body,
                        "{} ↓ {}  ↑ {}\n{} · {} · {}",
                        rows[7],
                        fmt_mbps(l.rx_mbps),
                        fmt_mbps(l.tx_mbps),
                        l.band.label(),
                        l.phy.label(),
                        l.rssi.map(|r| format!("{r} dBm")).unwrap_or_else(|| tr!(
                            "Signal unavailable",
                            "Không đọc được tín hiệu"
                        )
                        .into())
                    );
                }
                if let Some(test) = s.speeds.last() {
                    let _ = writeln!(
                        body,
                        "\n{} ({}, {})\n↓ {}  ↑ {}  ·  {}",
                        tr!("Last speed test", "Lần đo tốc độ gần nhất"),
                        test.network,
                        util::age(test.at),
                        fmt_mbps(test.down_mbps),
                        fmt_mbps(test.up_mbps),
                        fmt_ms(test.ping_ms)
                    );
                }
                if s.task.is_none() {
                    add(tr!("Run speed test", "Đo tốc độ"), Action::Speed);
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
                    let _ = writeln!(
                        body,
                        "\n{}  {trend}",
                        tr!("Recent quality", "Chất lượng gần đây")
                    );
                }
            }
            1 => {
                let _ = writeln!(body, "{}\n", s.pilot);
                if let Some(block) = &s.block {
                    let _ = writeln!(
                        body,
                        "{} {}\n",
                        tr!("Switching paused:", "Tạm dừng chuyển AP:"),
                        block.label()
                    );
                }
                if s.scanning {
                    let _ = writeln!(body, "{}\n", tr!("Scanning…", "Đang quét…"));
                }
                if let Some(e) = s.scan_error.as_ref().or(s.wifi_error.as_ref()) {
                    let _ = writeln!(body, "{e}\n");
                    if *e == crate::model::NetError::Location {
                        add(tr!("Location settings", "Cài đặt vị trí"), Action::Location);
                    }
                }
                if !s.scanning && s.task.is_none() {
                    add(tr!("Scan", "Quét"), Action::Scan);
                }
                let _ = writeln!(
                    body,
                    "{}\n",
                    tr!(
                        "Access points · predicted ranking",
                        "Điểm truy cập · xếp hạng dự đoán"
                    )
                );
                for c in &s.ranked {
                    let view_only = tr!("View only", "Chỉ xem");
                    let state = if c.current {
                        tr!("Connected", "Đang kết nối")
                    } else if !crate::sys::can_switch() {
                        view_only
                    } else if c.eligible {
                        tr!("Eligible", "Có thể chuyển")
                    } else {
                        c.why_not.as_deref().unwrap_or(view_only)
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
                    let _ = writeln!(
                        body,
                        "{}",
                        tr!("No access points available.", "Không có điểm truy cập nào.")
                    );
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
                        add(
                            tr!("Try top candidate", "Thử AP tốt nhất"),
                            Action::Connect(c.bss.bssid),
                        );
                        add(tr!("Find fastest", "Tìm AP nhanh nhất"), Action::Find);
                    }
                } else if !crate::sys::can_switch() {
                    let _ = writeln!(body, "\n{}", tr!(
                        "macOS manages association. NetPilot ranks visible access points and monitors your current network.",
                        "macOS tự chọn AP để kết nối. NetPilot xếp hạng các AP nhìn thấy được và theo dõi mạng hiện tại."
                    ));
                }
                if !s.trials.is_empty() {
                    let _ = writeln!(body, "\n{}", tr!("Measured trials", "Kết quả đo thử"));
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
                        "{} · {} · {}{}\n   IPv4: {}   {}: {}\n   Router: {}\n",
                        a.name,
                        a.kind.label(),
                        if a.up {
                            tr!("Up", "Hoạt động")
                        } else {
                            tr!("Down", "Ngắt")
                        },
                        if a.primary {
                            tr!(" · Default route", " · Tuyến mặc định")
                        } else {
                            ""
                        },
                        a.ipv4.join(", "),
                        tr!("IPv6 addresses", "Địa chỉ IPv6"),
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
                    let _ = writeln!(
                        body,
                        "{}",
                        tr!("Collecting evidence…", "Đang thu thập dữ liệu…")
                    );
                }
                for f in &s.findings {
                    let _ = writeln!(
                        body,
                        "{} · {} · {}% {}\n{}\n{}\n",
                        f.level.label(),
                        f.title,
                        f.confidence,
                        tr!("confidence", "tin cậy"),
                        f.evidence,
                        f.advice
                    );
                }
            }
            4 => {
                if s.events.is_empty() {
                    let _ = writeln!(
                        body,
                        "{}",
                        tr!(
                            "Activity will appear after speed tests, suggestions or Wi-Fi changes.",
                            "Hoạt động sẽ xuất hiện sau khi đo tốc độ, gợi ý hoặc thay đổi Wi-Fi."
                        )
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
                let mode = match s.settings.mode {
                    Mode::Watch => tr!("Watch", "Theo dõi"),
                    Mode::Suggest => tr!("Suggest", "Gợi ý"),
                    Mode::Auto => tr!("Auto", "Tự động"),
                };
                let yes = |on: bool| {
                    if on {
                        tr!("on", "bật")
                    } else {
                        tr!("off", "tắt")
                    }
                };
                let _ = writeln!(
                    body,
                    "NetPilot {}\n{}\n\n{} {mode}\n{} {}\n{} {}\n{} {}\n",
                    updates::CURRENT,
                    self.update_status,
                    tr!("Mode:", "Chế độ:"),
                    tr!("Other saved networks:", "Mạng đã lưu khác:"),
                    yes(s.settings.other_networks),
                    tr!(
                        "Keep running after closing the window:",
                        "Tiếp tục chạy sau khi đóng cửa sổ:"
                    ),
                    yes(s.settings.close_to_tray),
                    tr!("Language:", "Ngôn ngữ:"),
                    language_name(s.settings.language),
                );
                if crate::sys::can_switch() {
                    add(
                        if s.settings.mode == Mode::Watch {
                            tr!("Suggest", "Gợi ý")
                        } else {
                            tr!("Watch only", "Chỉ theo dõi")
                        },
                        Action::Mode,
                    );
                    if s.settings.mode == Mode::Auto
                        || s.link.as_ref().is_some_and(|l| !l.profile.is_empty())
                    {
                        add(
                            if s.settings.mode == Mode::Auto {
                                tr!("Disable auto", "Tắt tự động")
                            } else {
                                tr!("Auto", "Tự động")
                            },
                            Action::Auto,
                        );
                    }
                    add(
                        if s.settings.other_networks {
                            tr!("Current Wi-Fi only", "Chỉ Wi-Fi hiện tại")
                        } else {
                            tr!("Allow other Wi-Fi", "Cho phép Wi-Fi khác")
                        },
                        Action::Other,
                    );
                }
                add(
                    if s.settings.close_to_tray {
                        tr!("Quit on close", "Thoát khi đóng")
                    } else {
                        tr!("Keep in tray", "Giữ trong khay")
                    },
                    Action::Tray,
                );
                add(
                    tr!("Toggle login start", "Bật/tắt khởi động cùng máy"),
                    Action::Startup,
                );
                let next = next_language(s.settings.language);
                add(
                    &format!(
                        "{} {}",
                        tr!("Language:", "Ngôn ngữ:"),
                        language_name(s.settings.language)
                    ),
                    Action::Language(next),
                );
                add(
                    if self.update.is_some() {
                        tr!("Open release", "Mở bản phát hành")
                    } else {
                        tr!("Check for updates", "Kiểm tra cập nhật")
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
            add(tr!("Cancel test", "Hủy kiểm tra"), Action::Cancel);
        }
        View {
            heading: tabs()[self.tab].into(),
            body,
            buttons,
        }
    }
}
