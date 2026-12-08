//! The background engine. It owns all measurements and decisions, so
//! NetPilot keeps working while its window is closed.
//!
//! Threads:
//! * **engine**: state, scoring, the pilot, commands from the UI;
//! * **prober**: one probe round every few seconds (gateway ping, TCP
//!   handshakes, an occasional DNS lookup), sent to the engine;
//! * short-lived workers for scans, speed tests and "find fastest".
//!
//! The UI never blocks: it sends [`Command`]s and copies the latest
//! [`Snapshot`] when its version changes.

use std::{
    collections::VecDeque,
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use crate::{
    diagnose::{self, Facts, Finding},
    i18n::tr,
    model::{Adapter, Band, Bss, Kind, Link, Mac, NetError},
    pilot::{self, Block, Candidate, Decision, Obs, Phase, Pilot},
    probe::{self, Window},
    score::{self, Inputs, Score},
    settings::{Mode, Settings},
    speedtest,
    store::{EventKind, SpeedResult, Store},
    util,
};

const HISTORY: usize = 600;
const WINDOW: usize = 20;
const SAVE_EVERY: u64 = 300;

#[derive(Clone, Debug)]
pub enum Command {
    Scan,
    Connect(Mac),
    /// Accept the current suggestion.
    FindFastest,
    SpeedTest,
    Cancel,
    Settings(Settings),
    /// The window became visible or hidden (probe rate).
    Visible(bool),
    Quit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub at: u64,
    pub score: Option<f32>,
    pub internet_ms: Option<f32>,
    pub gateway_ms: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskKind {
    SpeedTest,
    FindFastest,
    Switch,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub kind: TaskKind,
    pub text: String,
    pub started: u64,
}

/// One network measured by "Find fastest".
#[derive(Clone, Debug, PartialEq)]
pub struct Trial {
    pub ssid: String,
    pub bssid: Mac,
    pub band: Band,
    pub rssi: i32,
    pub ping_ms: Option<f64>,
    pub down_mbps: Option<f64>,
    pub note: String,
    pub winner: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub id: u64,
    pub title: String,
    pub body: String,
    /// Clicking the notification accepts the suggestion.
    pub actionable: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub version: u64,
    pub link: Option<Link>,
    pub wifi_error: Option<NetError>,
    pub adapters: Vec<Adapter>,
    pub gateway: Option<IpAddr>,
    pub gateway_ms: Option<f64>,
    pub internet_ms: Option<f64>,
    pub dns_ms: Option<f64>,
    pub jitter_ms: Option<f64>,
    pub loss_pct: Option<f64>,
    pub rx_bps: Option<f64>,
    pub tx_bps: Option<f64>,
    pub score: Option<Score>,
    pub samples: usize,
    pub history: VecDeque<Point>,
    pub ranked: Vec<Candidate>,
    pub scan_at: Option<u64>,
    pub scan_error: Option<NetError>,
    pub scanning: bool,
    pub findings: Vec<Finding>,
    pub pilot: String,
    pub block: Option<Block>,
    pub suggestion: Option<Candidate>,
    pub task: Option<Task>,
    pub trials: Vec<Trial>,
    pub speeds: Vec<SpeedResult>,
    pub events: Vec<crate::store::Event>,
    pub settings: Settings,
    pub notice: Option<Notice>,
}

impl Snapshot {
    pub fn primary(&self) -> Option<&Adapter> {
        self.adapters.iter().find(|a| a.primary)
    }

    /// A VPN carries the Internet traffic: it holds the route to the probe
    /// targets. Mesh networks (Tailscale, ZeroTier) and split tunnels only
    /// reach private addresses and leave this false.
    pub fn vpn(&self) -> bool {
        self.primary().is_some_and(|a| a.kind == Kind::Vpn)
    }

    pub fn current_candidate(&self) -> Option<&Candidate> {
        self.ranked.iter().find(|c| c.current)
    }
}

enum Msg {
    Cmd(Command),
    Probe(ProbeRound),
    Scanned(Result<Vec<Bss>, NetError>),
    Progress(TaskKind, String),
    SpeedDone(speedtest::Result, Option<Link>),
    TrialsDone(Vec<Trial>, String),
    Switched(Result<(), NetError>, Candidate, bool),
}

struct ProbeRound {
    gateway_ms: Option<f64>,
    gateway_tried: bool,
    internet_ms: Option<f64>,
    dns_ms: Option<f64>,
}

struct ProbeConfig {
    gateway: Option<IpAddr>,
    targets: Vec<SocketAddr>,
    interval: Duration,
    paused: bool,
}

pub struct Engine {
    tx: Sender<Msg>,
    shared: Arc<Mutex<Snapshot>>,
}

impl Engine {
    pub fn start() -> Engine {
        let (tx, rx) = mpsc::channel();
        let settings = Settings::load();
        let store = Store::load();
        let snapshot = Snapshot {
            settings: settings.clone(),
            events: store.events.clone(),
            speeds: store.speeds.clone(),
            pilot: tr!("Starting…", "Đang khởi động…").into(),
            ..Snapshot::default()
        };
        let shared = Arc::new(Mutex::new(snapshot));
        let config = Arc::new(Mutex::new(ProbeConfig {
            gateway: None,
            targets: probe::parse_targets(&settings.targets),
            interval: Duration::from_secs(settings.interval),
            paused: false,
        }));
        {
            let tx = tx.clone();
            let config = config.clone();
            std::thread::Builder::new()
                .name("prober".into())
                .stack_size(256 * 1024)
                .spawn(move || prober(tx, config))
                .ok();
        }
        {
            let tx2 = tx.clone();
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("engine".into())
                .stack_size(512 * 1024)
                .spawn(move || {
                    let mut state = State::new(settings, store, tx2, shared, config);
                    state.run(rx);
                })
                .ok();
        }
        Engine { tx, shared }
    }

    pub fn send(&self, command: Command) {
        let _ = self.tx.send(Msg::Cmd(command));
    }

    /// A copy of the snapshot when it changed since `seen`.
    pub fn snapshot_since(&self, seen: &mut u64) -> Option<Snapshot> {
        let s = self.shared.lock().ok()?;
        if s.version == *seen {
            return None;
        }
        *seen = s.version;
        Some(s.clone())
    }
}

fn prober(tx: Sender<Msg>, config: Arc<Mutex<ProbeConfig>>) {
    let mut round: u64 = 0;
    loop {
        let (gateway, targets, interval, paused) = {
            let Ok(c) = config.lock() else { return };
            (c.gateway, c.targets.clone(), c.interval, c.paused)
        };
        if !paused {
            let started = Instant::now();
            let (gateway_ms, internet_ms) = std::thread::scope(|s| {
                let g = s.spawn(|| {
                    gateway.and_then(|ip| crate::sys::ping(ip, Duration::from_millis(1000)))
                });
                let i = probe::internet_rtt(&targets, Duration::from_millis(1500));
                (g.join().ok().flatten(), i)
            });
            // DNS every 10th round: it is the slowest probe and changes little.
            let dns_ms = (round % 10 == 0)
                .then(|| probe::dns_ms(crate::store::random_u64()))
                .flatten();
            round += 1;
            let msg = ProbeRound {
                gateway_ms,
                gateway_tried: gateway.is_some(),
                internet_ms,
                dns_ms,
            };
            if tx.send(Msg::Probe(msg)).is_err() {
                return;
            }
            std::thread::sleep(
                interval
                    .saturating_sub(started.elapsed())
                    .max(Duration::from_millis(200)),
            );
        } else {
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

struct State {
    s: Snapshot,
    settings: Settings,
    store: Store,
    pilot: Pilot,
    tx: Sender<Msg>,
    shared: Arc<Mutex<Snapshot>>,
    config: Arc<Mutex<ProbeConfig>>,
    gw: Window,
    net: Window,
    smooth: Option<f64>,
    scan: Vec<Bss>,
    last_bssid: Option<Mac>,
    last_counters: Option<(Instant, u64, u64, String)>,
    tx_history: VecDeque<f64>,
    cancel: Arc<AtomicBool>,
    visible: bool,
    last_save: u64,
    notice_id: u64,
    dirty_store: bool,
}

impl State {
    fn new(
        settings: Settings,
        store: Store,
        tx: Sender<Msg>,
        shared: Arc<Mutex<Snapshot>>,
        config: Arc<Mutex<ProbeConfig>>,
    ) -> State {
        let s = shared.lock().map(|s| s.clone()).unwrap_or_default();
        State {
            s,
            settings,
            store,
            pilot: Pilot::default(),
            tx,
            shared,
            config,
            gw: Window::new(WINDOW),
            net: Window::new(WINDOW),
            smooth: None,
            scan: Vec::new(),
            last_bssid: None,
            last_counters: None,
            tx_history: VecDeque::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            visible: true,
            last_save: util::now(),
            notice_id: 0,
            dirty_store: false,
        }
    }

    fn run(&mut self, rx: Receiver<Msg>) {
        self.refresh_network();
        // A cached scan right away, a fresh one shortly after.
        if let Ok(list) = crate::sys::scan(false) {
            self.scan = list;
        }
        self.start_scan();
        self.publish();
        loop {
            match rx.recv_timeout(Duration::from_secs(30)) {
                Ok(Msg::Cmd(Command::Quit)) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(msg) => self.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = util::now();
            if self.dirty_store && now.saturating_sub(self.last_save) >= SAVE_EVERY {
                self.save();
            }
            self.publish();
        }
        self.cancel.store(true, Ordering::SeqCst);
        self.save();
    }

    fn save(&mut self) {
        let _ = self.store.save();
        self.last_save = util::now();
        self.dirty_store = false;
    }

    fn publish(&mut self) {
        self.s.version += 1;
        self.s.settings = self.settings.clone();
        self.s.pilot = self.pilot.status(util::now());
        if let Ok(mut shared) = self.shared.lock() {
            *shared = self.s.clone();
        }
    }

    fn notify(&mut self, title: String, body: String, actionable: bool) {
        if !self.settings.notifications && !actionable {
            return;
        }
        self.notice_id += 1;
        self.s.notice = Some(Notice {
            id: self.notice_id,
            title,
            body,
            actionable,
        });
    }

    fn log(&mut self, kind: EventKind, text: String, before: Option<f64>, after: Option<f64>) {
        self.store.log(kind, text, before, after);
        self.s.events = self.store.events.clone();
        self.dirty_store = true;
    }

    fn update_probe_config(&self) {
        if let Ok(mut c) = self.config.lock() {
            c.gateway = self.s.gateway;
            c.targets = probe::parse_targets(&self.settings.targets);
            let secs = if self.visible {
                self.settings.interval
            } else {
                match self.settings.mode {
                    Mode::Watch => 30,
                    Mode::Suggest => 10,
                    // Auto reacts on its own, so keep watching closely.
                    Mode::Auto => 5,
                }
            };
            c.interval = Duration::from_secs(secs);
            c.paused = matches!(
                self.s.task,
                Some(Task {
                    kind: TaskKind::FindFastest,
                    ..
                })
            );
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Cmd(cmd) => self.command(cmd),
            Msg::Probe(round) => self.on_probe(round),
            Msg::Scanned(result) => {
                self.s.scanning = false;
                match result {
                    Ok(list) => {
                        self.scan = list;
                        self.s.scan_at = Some(util::now());
                        self.s.scan_error = None;
                    }
                    Err(e) => self.s.scan_error = Some(e),
                }
                self.rerank();
                self.decide();
            }
            Msg::Progress(kind, text) => {
                if let Some(task) = self.s.task.as_mut().filter(|t| t.kind == kind) {
                    task.text = text;
                }
            }
            Msg::SpeedDone(r, link) => {
                self.s.task = None;
                let result = SpeedResult {
                    at: util::now(),
                    network: link
                        .as_ref()
                        .map(|l| l.ssid.clone())
                        .or_else(|| self.s.primary().map(|a| a.name.clone()))
                        .unwrap_or_default(),
                    band: link
                        .as_ref()
                        .map(|l| l.band.label().to_string())
                        .unwrap_or_else(|| "—".into()),
                    ping_ms: r.ping_ms,
                    down_mbps: r.down_mbps,
                    up_mbps: r.up_mbps,
                };
                if let (Some(l), Some(d)) = (&link, r.down_mbps) {
                    self.store.record_speed(&l.bssid, d, util::now());
                }
                self.store.add_speed(result.clone());
                self.s.speeds = self.store.speeds.clone();
                let text = format!(
                    "{} {}: ↓ {} · ↑ {} · {}",
                    tr!("Speed test", "Đo tốc độ"),
                    result.network,
                    fmt_mbps(r.down_mbps),
                    fmt_mbps(r.up_mbps),
                    fmt_ms(r.ping_ms)
                );
                self.log(EventKind::SpeedTest, text, None, None);
                self.save();
            }
            Msg::TrialsDone(trials, summary) => {
                self.s.task = None;
                for t in &trials {
                    if let Some(d) = t.down_mbps {
                        self.store.record_speed(&t.bssid, d, util::now());
                    }
                }
                self.s.trials = trials;
                self.log(EventKind::FindFastest, summary.clone(), None, None);
                self.notify(
                    tr!(
                        "Fastest network test finished",
                        "Đã tìm xong mạng nhanh nhất"
                    )
                    .into(),
                    summary,
                    false,
                );
                self.reset_windows();
                self.pilot.phase = Phase::Cooldown {
                    until: util::now() + pilot::COOLDOWN,
                };
                self.update_probe_config();
                self.start_scan();
                self.save();
            }
            Msg::Switched(result, target, verify) => {
                self.s.task = None;
                match result {
                    Ok(()) => {
                        if !verify {
                            self.pilot.manual(util::now());
                            self.reset_windows();
                            self.refresh_network();
                            self.rerank();
                            self.log(
                                EventKind::Switched,
                                format!(
                                    "{} {}",
                                    tr!("Switched to", "Đã chuyển sang"),
                                    describe(&target.bss)
                                ),
                                self.smooth,
                                None,
                            );
                        }
                    }
                    Err(e) => {
                        if verify {
                            self.pilot.phase = Phase::Cooldown {
                                until: util::now() + pilot::COOLDOWN,
                            };
                            self.store
                                .avoid(&target.bss.bssid, util::now() + pilot::AVOID_FOR);
                        } else {
                            self.pilot.hold_until = 0;
                        }
                        self.log(
                            EventKind::Failed,
                            format!(
                                "{} {}: {e}",
                                tr!("Could not switch to", "Không chuyển được sang"),
                                describe(&target.bss)
                            ),
                            None,
                            None,
                        );
                    }
                }
            }
        }
        self.update_probe_config();
    }

    fn command(&mut self, cmd: Command) {
        match cmd {
            Command::Scan => self.start_scan(),
            Command::Connect(bssid) => {
                if let Some(c) = self.s.ranked.iter().find(|c| c.bss.bssid == bssid).cloned() {
                    self.switch(c, false);
                }
            }
            Command::SpeedTest => self.start_speed_test(),
            Command::FindFastest => self.start_find_fastest(),
            Command::Cancel => self.cancel.store(true, Ordering::SeqCst),
            Command::Settings(new) => {
                self.settings = new;
                let _ = self.settings.save();
                self.rerank();
            }
            Command::Visible(v) => self.visible = v,
            Command::Quit => {}
        }
    }

    fn start_scan(&mut self) {
        if self.s.scanning
            || self
                .s
                .task
                .as_ref()
                .is_some_and(|t| t.kind == TaskKind::FindFastest)
        {
            return;
        }
        self.s.scanning = true;
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("scan".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let _ = tx.send(Msg::Scanned(crate::sys::scan(true)));
            })
            .ok();
    }

    fn reset_windows(&mut self) {
        self.gw.clear();
        self.net.clear();
        self.smooth = None;
    }

    fn refresh_network(&mut self) {
        let now = Instant::now();
        self.s.adapters = crate::sys::adapters();
        match crate::sys::wifi_link() {
            Ok(link) => {
                self.s.link = link;
                self.s.wifi_error = None;
            }
            Err(e) => {
                self.s.link = None;
                self.s.wifi_error = Some(e);
            }
        }
        let primary = self.s.primary().cloned();
        self.s.gateway = primary
            .as_ref()
            .and_then(|a| a.gateways.iter().find(|g| g.is_ipv4()).copied());

        // Throughput from the byte counters of the primary adapter.
        if let Some(a) = &primary {
            if let Some((t0, rx0, tx0, id)) = &self.last_counters {
                let secs = now.duration_since(*t0).as_secs_f64();
                if *id == a.id && secs > 0.5 && a.rx_bytes >= *rx0 && a.tx_bytes >= *tx0 {
                    self.s.rx_bps = Some((a.rx_bytes - rx0) as f64 * 8.0 / secs);
                    self.s.tx_bps = Some((a.tx_bytes - tx0) as f64 * 8.0 / secs);
                }
            }
            self.last_counters = Some((now, a.rx_bytes, a.tx_bytes, a.id.clone()));
        } else {
            self.s.rx_bps = None;
            self.s.tx_bps = None;
        }
        if let Some(tx) = self.s.tx_bps {
            self.tx_history.push_back(tx);
            if self.tx_history.len() > 4 {
                self.tx_history.pop_front();
            }
        }

        // Roaming detection: Windows or the user moved us to another AP.
        let bssid = self.s.link.as_ref().map(|l| l.bssid);
        if bssid != self.last_bssid {
            if let (Some(_), Some(link)) = (self.last_bssid, &self.s.link) {
                let ours = matches!(self.pilot.phase, Phase::Verifying { to, .. } if to == link.bssid)
                    || self.s.task.is_some();
                if !ours {
                    let text = format!(
                        "{} {} ({}, {})",
                        tr!("Now on", "Đang dùng"),
                        link.ssid,
                        link.band.label(),
                        link.bssid.masked()
                    );
                    self.log(EventKind::Note, text, None, None);
                }
            }
            self.last_bssid = bssid;
            self.reset_windows();
        }
    }

    fn on_probe(&mut self, round: ProbeRound) {
        self.refresh_network();
        let online = self.s.primary().is_some();
        self.net.push(if online { round.internet_ms } else { None });
        if round.gateway_tried {
            self.gw.push(round.gateway_ms);
        }
        if let Some(d) = round.dns_ms {
            self.s.dns_ms = Some(d);
        }
        self.s.internet_ms = self.net.median(5);
        self.s.gateway_ms = self.gw.median(5);
        self.s.loss_pct = self.net.loss_pct();
        self.s.jitter_ms = self.net.jitter();
        self.s.samples = self.net.len();

        let link = self.s.link.clone();
        let wifi_primary = self.s.primary().is_some_and(|a| a.kind == Kind::Wifi);
        let recent_speed = link
            .as_ref()
            .and_then(|l| self.store.ap(&l.bssid))
            .and_then(|s| s.best_mbps)
            .filter(|_| false); // best-ever is not "now"; keep link rate below.
        let link_mbps = if wifi_primary {
            link.as_ref().and_then(|l| match (l.rx_mbps, l.tx_mbps) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            })
        } else {
            self.s
                .primary()
                .and_then(|a| a.link_bps)
                .map(|b| b as f64 / 1e6)
        };
        let inputs = Inputs {
            rssi: if wifi_primary {
                link.as_ref().and_then(|l| l.rssi)
            } else {
                None
            },
            internet_ms: self.s.internet_ms,
            loss_pct: self.s.loss_pct,
            jitter_ms: self.s.jitter_ms,
            mbps: recent_speed.or(link_mbps),
        };
        self.s.score = if online {
            score::measured(&inputs)
        } else {
            Some(Score {
                value: 0.0,
                confidence: 1.0,
            })
        };
        if let Some(sc) = self.s.score {
            self.smooth = Some(score::ema(self.smooth, sc.value, 0.3));
            if let (Some(l), true) = (&link, wifi_primary && self.net.len() >= 5) {
                self.store.record(&l.bssid, sc.value, util::now());
                self.dirty_store = true;
            }
        }
        let point = Point {
            at: util::now(),
            score: self.s.score.map(|s| s.value as f32),
            internet_ms: round.internet_ms.map(|v| v as f32),
            gateway_ms: round.gateway_ms.map(|v| v as f32),
        };
        self.s.history.push_back(point);
        if self.s.history.len() > HISTORY {
            self.s.history.pop_front();
        }

        self.s.block = if self.s.task.is_some() {
            Some(Block::Task)
        } else if self.settings.respect_vpn && self.s.vpn() {
            Some(Block::Vpn)
        } else if self.settings.respect_calls
            && self.tx_history.len() >= 4
            && self.tx_history.iter().all(|&t| t > 300_000.0)
        {
            Some(Block::Busy)
        } else {
            None
        };
        self.rerank();
        self.diagnose();
        self.decide();
    }

    fn rerank(&mut self) {
        self.s.ranked = pilot::rank(
            &self.scan,
            self.s.link.as_ref(),
            &self.store,
            &self.settings,
            util::now(),
        );
        // A suggestion is dropped once it no longer holds.
        if let Some(sug) = &self.s.suggestion {
            if !self
                .s
                .ranked
                .iter()
                .any(|c| c.eligible && c.bss.bssid == sug.bss.bssid)
            {
                self.s.suggestion = None;
            }
        }
    }

    fn diagnose(&mut self) {
        let primary = self.s.primary();
        let cur = self.s.current_candidate();
        let better = {
            let obs = self.obs();
            self.pilot.best(&obs, &self.settings, true).map(|b| {
                (
                    describe(&b.bss),
                    b.prediction.score - cur.map_or(0.0, |c| c.prediction.score),
                )
            })
        };
        let facts = Facts {
            wifi: primary.is_some_and(|a| a.kind == Kind::Wifi),
            kind: primary.map(|a| a.kind),
            rssi: self.s.link.as_ref().and_then(|l| l.rssi),
            band_2ghz: self.s.link.as_ref().is_some_and(|l| l.band == Band::G2),
            busy_pct: cur.and_then(|c| c.bss.busy_pct),
            stations: cur.and_then(|c| c.bss.stations),
            gateway_ms: self.s.gateway_ms,
            internet_ms: self.s.internet_ms,
            loss_pct: self.s.loss_pct,
            gateway_loss_pct: self.gw.loss_pct(),
            jitter_ms: self.s.jitter_ms,
            dns_ms: self.s.dns_ms,
            link_mbps: None,
            has_ip: primary.is_some_and(|a| !a.ipv4.is_empty()),
            self_assigned: primary.is_some_and(|a| a.autoconfig),
            has_gateway: self.s.gateway.is_some(),
            vpn: self.s.vpn(),
            better_ap: better,
            samples: self.s.samples,
        };
        // An adapter with a self-assigned address has no default route, so
        // check the Wi-Fi adapter too.
        let mut facts = facts;
        if facts.kind.is_none() {
            if let Some(w) = self
                .s
                .adapters
                .iter()
                .find(|a| a.kind == Kind::Wifi && a.up && a.autoconfig)
            {
                facts.kind = Some(w.kind);
                facts.self_assigned = true;
                facts.has_ip = true;
            }
        }
        self.s.findings = diagnose::run(&facts);
    }

    fn obs(&self) -> Obs<'_> {
        Obs {
            now: util::now(),
            link: self.s.link.as_ref(),
            online: self.s.primary().is_some() && self.net.last().is_some(),
            score: self.smooth,
            ranked: &self.s.ranked,
            scan_at: self.s.scan_at,
            block: self.s.block.clone(),
        }
    }

    fn decide(&mut self) {
        if self.s.task.is_some() || !crate::sys::can_switch() {
            return;
        }
        let decision = {
            let obs = Obs {
                now: util::now(),
                link: self.s.link.as_ref(),
                online: self.s.primary().is_some() && self.net.last().is_some(),
                score: self.smooth,
                ranked: &self.s.ranked,
                scan_at: self.s.scan_at,
                block: self.s.block.clone(),
            };
            self.pilot.tick(&obs, &self.settings)
        };
        match decision {
            Decision::Nothing => {}
            Decision::Scan => self.start_scan(),
            Decision::Suggest(c) => {
                let body = format!(
                    "{}{}",
                    describe(&c.bss),
                    if c.reasons.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", c.reasons.join(", "))
                    }
                );
                self.log(
                    EventKind::Suggested,
                    format!("{} {body}", tr!("Suggested", "Gợi ý")),
                    self.smooth,
                    None,
                );
                self.s.suggestion = Some(c);
                self.notify(
                    tr!(
                        "A faster access point is nearby",
                        "Có điểm phát Wi-Fi nhanh hơn ở gần"
                    )
                    .into(),
                    format!("{body}\n{}", tr!("Click to switch.", "Bấm để chuyển.")),
                    true,
                );
            }
            Decision::Switch(c) => self.switch(c, true),
            Decision::Verified { to, before, after } => {
                let name = self
                    .s
                    .link
                    .as_ref()
                    .filter(|l| l.bssid == to)
                    .map(|l| format!("{} ({})", l.ssid, l.band.label()))
                    .unwrap_or_else(|| to.masked());
                self.log(
                    EventKind::Switched,
                    format!(
                        "{} {name}",
                        tr!("Switched and verified:", "Đã chuyển và kiểm chứng:")
                    ),
                    before,
                    after,
                );
                self.notify(
                    tr!(
                        "Switched to a faster access point",
                        "Đã chuyển sang điểm phát nhanh hơn"
                    )
                    .into(),
                    format!("{name}: {} → {}", fmt_score(before), fmt_score(after)),
                    false,
                );
            }
            Decision::Rollback {
                to,
                failed,
                before,
                after,
            } => {
                self.store.avoid(&failed, util::now() + pilot::AVOID_FOR);
                let restored = join_verified(&to.1, &to.2, to.0, &AtomicBool::new(false)).is_ok();
                let message = if restored {
                    tr!(
                        "Returned to the previous access point.",
                        "Đã quay lại điểm phát trước đó."
                    )
                } else {
                    tr!(
                        "Could not confirm the original access point. Check your Wi-Fi connection.",
                        "Không xác nhận được điểm phát ban đầu. Hãy kiểm tra kết nối Wi-Fi."
                    )
                };
                self.log(
                    if restored {
                        EventKind::RolledBack
                    } else {
                        EventKind::Failed
                    },
                    message.into(),
                    before,
                    after,
                );
                self.notify(
                    tr!("Wi-Fi switch result", "Kết quả chuyển Wi-Fi").into(),
                    message.into(),
                    false,
                );
            }
        }
    }

    fn switching_allowed(&self) -> bool {
        crate::sys::can_switch()
            && self.s.task.is_none()
            && self.s.block.is_none()
            && !matches!(self.pilot.phase, Phase::Verifying { .. })
            && self
                .s
                .primary()
                .is_some_and(|adapter| adapter.kind == Kind::Wifi)
            && crate::sys::wifi_is_primary()
            && self
                .s
                .link
                .as_ref()
                .is_some_and(|link| !link.profile.is_empty() && !link.bssid.is_zero())
    }

    /// `verify` marks an automatic switch: it is measured and rolled back if it
    /// is not better. A hand-picked switch (`verify == false`) just joins the AP
    /// you chose and Autopilot keeps it.
    fn switch(&mut self, target: Candidate, verify: bool) {
        let allowed = if verify {
            target.eligible && self.switching_allowed()
        } else {
            target.joinable
                && crate::sys::can_switch()
                && self.s.task.is_none()
                && self.s.link.is_some()
        };
        if !allowed {
            return;
        }
        if !verify {
            // Your choice wins over any automatic step in progress.
            self.pilot.manual(util::now());
            self.store.avoid(&target.bss.bssid, 0);
        }
        let Some(profile) = target.bss.profile.clone() else {
            return;
        };
        if verify {
            self.pilot.switching(
                target.bss.bssid,
                self.s.link.as_ref(),
                self.smooth,
                util::now(),
            );
        }
        self.s.suggestion = None;
        self.s.task = Some(Task {
            kind: TaskKind::Switch,
            text: format!(
                "{} {}",
                tr!("Switching to", "Đang chuyển sang"),
                describe(&target.bss)
            ),
            started: util::now(),
        });
        let tx = self.tx.clone();
        let original = self.s.link.clone();
        std::thread::Builder::new()
            .name("switch".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let r = join_verified(
                    &target.bss.ssid,
                    &profile,
                    target.bss.bssid,
                    &AtomicBool::new(false),
                );
                let r = r.map_err(|error| {
                    if restore_original(original.as_ref()) {
                        error
                    } else {
                        NetError::Failed(format!(
                            "{error}. {}",
                            tr!(
                                "Could not confirm restoration of the original access point.",
                                "Không xác nhận được việc nối lại điểm phát ban đầu."
                            )
                        ))
                    }
                });
                let _ = tx.send(Msg::Switched(r, target, verify));
            })
            .ok();
    }

    fn start_speed_test(&mut self) {
        if self.s.task.is_some() {
            return;
        }
        self.cancel = Arc::new(AtomicBool::new(false));
        self.s.task = Some(Task {
            kind: TaskKind::SpeedTest,
            text: tr!("Measuring latency…", "Đang đo độ trễ…").into(),
            started: util::now(),
        });
        let tx = self.tx.clone();
        let cancel = self.cancel.clone();
        let link = self.s.link.clone();
        std::thread::Builder::new()
            .name("speedtest".into())
            .spawn(move || {
                let r = speedtest::run(&cancel, &mut |stage| {
                    let text = match stage {
                        speedtest::Stage::Ping => {
                            tr!("Measuring latency…", "Đang đo độ trễ…").to_string()
                        }
                        speedtest::Stage::Download(m) => {
                            format!("{} {m:.0} Mbit/s", tr!("Download", "Tải xuống"))
                        }
                        speedtest::Stage::Upload(m) => {
                            format!("{} {m:.0} Mbit/s", tr!("Upload", "Tải lên"))
                        }
                    };
                    let _ = tx.send(Msg::Progress(TaskKind::SpeedTest, text));
                });
                let _ = tx.send(Msg::SpeedDone(r, link));
            })
            .ok();
    }

    /// Plan for "find fastest": the current AP plus the best APs of each saved network.
    fn trial_plan(&self) -> Vec<Candidate> {
        let mut plan: Vec<Candidate> = Vec::new();
        let current_ssid = self.s.link.as_ref().map(|l| l.ssid.clone());
        for c in &self.s.ranked {
            if (!c.eligible || c.hotspot) && !c.current {
                continue;
            }
            if c.bss.rssi < -82 {
                continue;
            }
            let same = plan.iter().filter(|p| p.bss.ssid == c.bss.ssid).count();
            let per_network = if Some(&c.bss.ssid) == current_ssid.as_ref() {
                3
            } else {
                1
            };
            if c.current || same < per_network {
                plan.push(c.clone());
            }
        }
        // Keep the current AP and the top predictions, at most 6 trials.
        plan.sort_by(|a, b| {
            b.current
                .cmp(&a.current)
                .then(b.prediction.score.total_cmp(&a.prediction.score))
        });
        plan.truncate(6);
        plan
    }

    fn start_find_fastest(&mut self) {
        if !self.switching_allowed() {
            return;
        }
        let plan = self.trial_plan();
        if plan.is_empty() {
            self.log(
                EventKind::Failed,
                tr!(
                    "No saved networks in range to test.",
                    "Không có mạng đã lưu nào trong vùng phủ để thử."
                )
                .into(),
                None,
                None,
            );
            return;
        }
        self.cancel = Arc::new(AtomicBool::new(false));
        self.s.trials.clear();
        self.s.task = Some(Task {
            kind: TaskKind::FindFastest,
            text: tr!("Preparing…", "Đang chuẩn bị…").into(),
            started: util::now(),
        });
        self.update_probe_config();
        let tx = self.tx.clone();
        let cancel = self.cancel.clone();
        let original = self.s.link.clone();
        let targets = probe::parse_targets(&self.settings.targets);
        std::thread::Builder::new()
            .name("find-fastest".into())
            .spawn(move || {
                let (trials, summary) = find_fastest(plan, original, &targets, &cancel, &tx);
                let _ = tx.send(Msg::TrialsDone(trials, summary));
            })
            .ok();
    }
}

/// Match the actual association, even when the Wi-Fi driver ignores the requested BSSID.
fn associated(ssid: &str, bssid: Mac) -> bool {
    crate::sys::wifi_link()
        .ok()
        .flatten()
        .is_some_and(|link| link.ssid == ssid && link.bssid == bssid)
}

fn join_verified(
    ssid: &str,
    profile: &str,
    bssid: Mac,
    cancel: &AtomicBool,
) -> Result<(), NetError> {
    if associated(ssid, bssid) {
        return Ok(());
    }
    crate::sys::connect(ssid, profile, Some(bssid))?;
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        if associated(ssid, bssid) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(350));
    }
    Err(NetError::Failed(
        tr!(
            "The requested access point could not be verified.",
            "Không xác minh được điểm phát yêu cầu."
        )
        .into(),
    ))
}

fn restore_original(original: Option<&Link>) -> bool {
    original.is_some_and(|link| {
        join_verified(
            &link.ssid,
            &link.profile,
            link.bssid,
            &AtomicBool::new(false),
        )
        .is_ok()
    })
}

fn usable_trial_route(ssid: &str, bssid: Mac) -> bool {
    associated(ssid, bssid) && crate::sys::wifi_is_primary()
}

fn wait_online(ssid: &str, bssid: Mac, targets: &[SocketAddr], cancel: &AtomicBool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        if usable_trial_route(ssid, bssid)
            && probe::internet_rtt(targets, Duration::from_millis(800)).is_some()
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    false
}

fn find_fastest(
    plan: Vec<Candidate>,
    original: Option<Link>,
    targets: &[SocketAddr],
    cancel: &AtomicBool,
    tx: &Sender<Msg>,
) -> (Vec<Trial>, String) {
    let mut trials = Vec::new();
    for (i, c) in plan.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let bss = &c.bss;
        let name = describe(bss);
        let _ = tx.send(Msg::Progress(
            TaskKind::FindFastest,
            format!(
                "{} {}/{}: {name}",
                tr!("Testing", "Đang thử"),
                i + 1,
                plan.len()
            ),
        ));
        let mut trial = Trial {
            ssid: bss.ssid.clone(),
            bssid: bss.bssid,
            band: bss.band,
            rssi: bss.rssi,
            ping_ms: None,
            down_mbps: None,
            note: String::new(),
            winner: false,
        };
        let profile = bss.profile.as_deref().or_else(|| {
            original
                .as_ref()
                .filter(|link| link.bssid == bss.bssid)
                .map(|link| link.profile.as_str())
        });
        if let Some(profile) = profile {
            if let Err(error) = join_verified(&bss.ssid, profile, bss.bssid, cancel) {
                trial.note = error.to_string();
            } else if !wait_online(&bss.ssid, bss.bssid, targets, cancel) {
                trial.note = tr!(
                    "No verified Internet route through this AP",
                    "Không xác minh được đường Internet qua điểm phát này"
                )
                .into();
            } else {
                let mut pings: Vec<f64> = (0..5)
                    .take_while(|_| !cancel.load(Ordering::Relaxed))
                    .filter_map(|_| probe::internet_rtt(targets, Duration::from_millis(1200)))
                    .collect();
                pings.sort_by(f64::total_cmp);
                trial.ping_ms = pings.get(pings.len() / 2).copied();
                if !cancel.load(Ordering::Relaxed) && usable_trial_route(&bss.ssid, bss.bssid) {
                    let speed = speedtest::download(4, cancel, &mut |_| {});
                    if usable_trial_route(&bss.ssid, bss.bssid) {
                        trial.down_mbps = speed;
                    } else {
                        trial.ping_ms = None;
                    }
                } else {
                    trial.ping_ms = None;
                }
                if trial.down_mbps.is_none() {
                    trial.note = tr!(
                        "No valid download measurement",
                        "Không có số đo tải xuống hợp lệ"
                    )
                    .into();
                }
            }
        }
        trials.push(trial);
    }

    // Choose among APs within 10% of the fastest result, then prefer lower latency.
    let peak = trials
        .iter()
        .filter_map(|trial| trial.down_mbps)
        .reduce(f64::max);
    let winner = peak.and_then(|peak| {
        trials
            .iter()
            .enumerate()
            .filter(|(_, trial)| trial.down_mbps.is_some_and(|speed| speed >= peak * 0.9))
            .min_by(|(_, a), (_, b)| {
                a.ping_ms
                    .unwrap_or(f64::MAX)
                    .total_cmp(&b.ping_ms.unwrap_or(f64::MAX))
                    .then_with(|| {
                        b.down_mbps
                            .unwrap_or_default()
                            .total_cmp(&a.down_mbps.unwrap_or_default())
                    })
            })
            .map(|(index, _)| index)
    });

    if !cancel.load(Ordering::Relaxed) {
        if let Some(index) = winner {
            let trial = &mut trials[index];
            let profile = plan
                .iter()
                .find(|c| c.bss.bssid == trial.bssid)
                .and_then(|c| c.bss.profile.as_deref())
                .or_else(|| {
                    original
                        .as_ref()
                        .filter(|link| link.bssid == trial.bssid)
                        .map(|link| link.profile.as_str())
                });
            if profile.is_some_and(|profile| {
                join_verified(&trial.ssid, profile, trial.bssid, cancel).is_ok()
            }) && wait_online(&trial.ssid, trial.bssid, targets, cancel)
                && !cancel.load(Ordering::Relaxed)
            {
                trial.winner = true;
                let summary = format!(
                    "{} {} ({}, {}): ↓ {} · {}",
                    tr!("Fastest tested:", "Nhanh nhất trong các điểm đã thử:"),
                    trial.ssid,
                    trial.band.label(),
                    trial.bssid.masked(),
                    fmt_mbps(trial.down_mbps),
                    fmt_ms(trial.ping_ms)
                );
                return (trials, summary);
            }
        }
    }
    let result = if cancel.load(Ordering::Relaxed) {
        tr!("Test cancelled.", "Đã hủy bài đo.")
    } else {
        tr!(
            "No measured access point could be selected.",
            "Không chọn được điểm phát đã đo."
        )
    };
    let recovery = if restore_original(original.as_ref()) {
        tr!(
            "Original access point verified.",
            "Đã xác minh điểm phát ban đầu."
        )
    } else {
        tr!(
            "Could not confirm the original access point. Check your Wi-Fi connection.",
            "Không xác nhận được điểm phát ban đầu. Hãy kiểm tra kết nối Wi-Fi."
        )
    };
    (trials, format!("{result} {recovery}"))
}

pub fn describe(b: &Bss) -> String {
    format!(
        "{} · {} · {} dBm",
        if b.ssid.is_empty() {
            tr!("(hidden)", "(ẩn)")
        } else {
            &b.ssid
        },
        b.band.label(),
        b.rssi
    )
}

pub fn fmt_mbps(v: Option<f64>) -> String {
    match v {
        Some(m) if m >= 100.0 => format!("{m:.0} Mbit/s"),
        Some(m) => format!("{m:.1} Mbit/s"),
        None => "—".into(),
    }
}

pub fn fmt_ms(v: Option<f64>) -> String {
    match v {
        Some(m) if m < 10.0 => format!("{m:.1} ms"),
        Some(m) => format!("{m:.0} ms"),
        None => "—".into(),
    }
}

pub fn fmt_score(v: Option<f64>) -> String {
    v.map(|s| format!("{s:.0}")).unwrap_or_else(|| "—".into())
}

#[cfg(test)]
mod vpn_tests {
    use super::*;

    fn adapter(kind: Kind, primary: bool) -> Adapter {
        Adapter {
            kind,
            up: true,
            ipv4: vec!["100.64.0.2/32".into()],
            primary,
            ..Adapter::default()
        }
    }

    #[test]
    fn mesh_vpn_without_default_route_does_not_pause_switching() {
        let mut s = Snapshot {
            adapters: vec![adapter(Kind::Wifi, true), adapter(Kind::Vpn, false)],
            ..Snapshot::default()
        };
        assert!(!s.vpn(), "Tailscale next to Wi-Fi is not a full tunnel");
        s.adapters = vec![adapter(Kind::Wifi, false), adapter(Kind::Vpn, true)];
        assert!(s.vpn(), "a VPN holding the default route pauses switching");
    }
}
