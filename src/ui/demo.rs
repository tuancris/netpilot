//! Made-up network data for screenshots and UI work (`NETPILOT_DEMO=1`).
//! Nothing here comes from the machine the app runs on. Text follows the
//! interface language.

use std::net::{IpAddr, Ipv4Addr};

use crate::{
    diagnose::{Finding, Level},
    engine::{Point, Snapshot, Trial},
    i18n::tr,
    model::{Adapter, Band, Bss, Kind, Link, Mac, Phy},
    pilot::Candidate,
    score::{Prediction, Score},
    store::{Event, EventKind, SpeedResult},
    util,
};

fn mac(last: u8) -> Mac {
    Mac([0x3c, 0x52, 0xa1, 0x10, 0x20, last])
}

fn ap(ssid: &str, last: u8, rssi: i32, mhz: u32, phy: Phy, score: f64, current: bool) -> Candidate {
    let band = Band::from_mhz(mhz);
    Candidate {
        bss: Bss {
            ssid: ssid.into(),
            bssid: mac(last),
            rssi,
            mhz,
            channel: crate::model::channel_from_mhz(mhz),
            band,
            phy,
            width: if band == Band::G2 { 20 } else { 80 },
            streams: 2,
            max_mbps: if band == Band::G2 { 287.0 } else { 1201.0 },
            stations: Some(6),
            busy_pct: Some(if band == Band::G2 { 58 } else { 21 }),
            secure: true,
            profile: (ssid == "Studio").then(|| "Studio".into()),
        },
        prediction: Prediction {
            score,
            mbps: score * 6.0,
            confidence: 0.8,
        },
        current,
        eligible: !current && ssid == "Studio",
        joinable: !current && ssid == "Studio",
        hotspot: false,
        measured: current,
        why_not: (ssid != "Studio").then(|| not_saved().into()),
        reasons: Vec::new(),
    }
}

fn not_saved() -> &'static str {
    tr!("Not a saved network", "Chưa lưu mật khẩu mạng này")
}

pub fn snapshot() -> Snapshot {
    let now = util::now();
    let gateway = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1));
    let history = (0..120u64)
        .map(|i| {
            let wave = ((i as f32) * 0.21).sin() * 6.0 + ((i as f32) * 0.07).cos() * 4.0;
            let dip = if (58..66).contains(&i) { -24.0 } else { 0.0 };
            Point {
                at: now - (120 - i) * 5,
                score: Some((86.0 + wave + dip).clamp(0.0, 100.0)),
                internet_ms: Some(18.0 - wave),
                gateway_ms: Some(2.0),
            }
        })
        .collect();
    let mut ranked = vec![
        ap("Studio", 0xca, -44, 5220, Phy::Ax, 96.0, true),
        ap("Studio", 0xce, -51, 5745, Phy::Ax, 92.0, false),
        ap("Studio", 0x2e, -60, 5180, Phy::Ac, 81.0, false),
        ap("Studio", 0xc9, -47, 2437, Phy::Ax, 74.0, false),
        ap("Guest Lounge", 0x71, -58, 5500, Phy::Ac, 69.0, false),
        ap("Studio", 0x2d, -63, 2412, Phy::N, 58.0, false),
        ap("Cafe Corner", 0x3e, -77, 2462, Phy::N, 27.0, false),
    ];
    ranked[4].why_not = Some(not_saved().into());
    Snapshot {
        version: 1,
        link: Some(Link {
            ssid: "Studio".into(),
            bssid: mac(0xca),
            profile: "Studio".into(),
            rssi: Some(-44),
            quality: Some(96),
            channel: Some(44),
            band: Band::G5,
            phy: Phy::Ax,
            rx_mbps: Some(1201.0),
            tx_mbps: Some(1201.0),
            security: "WPA3-Personal".into(),
        }),
        adapters: vec![
            Adapter {
                id: "wifi".into(),
                name: "Wi-Fi".into(),
                description: "Intel(R) Wi-Fi 6E AX211 160MHz".into(),
                kind: Kind::Wifi,
                up: true,
                ipv4: vec!["192.168.1.24".into()],
                ipv6: 2,
                gateways: vec![gateway],
                dns: vec![gateway],
                link_bps: Some(1_201_000_000),
                rx_bytes: 18_400_000_000,
                tx_bytes: 2_100_000_000,
                primary: true,
                ..Default::default()
            },
            Adapter {
                id: "eth".into(),
                name: "Ethernet".into(),
                description: "Realtek PCIe 2.5GbE Family Controller".into(),
                kind: Kind::Ethernet,
                up: false,
                ..Default::default()
            },
            Adapter {
                id: "vpn".into(),
                name: "WireGuard Tunnel".into(),
                description: "WireGuard Tunnel".into(),
                kind: Kind::Vpn,
                up: false,
                ..Default::default()
            },
        ],
        gateway: Some(gateway),
        gateway_ms: Some(1.8),
        internet_ms: Some(17.0),
        dns_ms: Some(24.0),
        jitter_ms: Some(2.6),
        loss_pct: Some(0.0),
        rx_bps: Some(48.2e6),
        tx_bps: Some(6.4e6),
        score: Some(Score {
            value: 94.0,
            confidence: 0.9,
        }),
        samples: 120,
        history,
        suggestion: None,
        ranked,
        scan_at: Some(now - 40),
        findings: vec![
            Finding {
                level: Level::Good,
                title: tr!("Connection looks healthy", "Kết nối ổn định").into(),
                evidence: tr!(
                    "Gateway 1.8 ms, Internet 17 ms, no probe loss over the last 10 minutes.",
                    "Gateway 1.8 ms, Internet 17 ms, không mất gói nào trong 10 phút qua."
                )
                .into(),
                // Healthy findings carry no advice.
                advice: String::new(),
                confidence: 92,
            },
            Finding {
                level: Level::Info,
                title: tr!("The 2.4 GHz channel is busy", "Kênh 2.4 GHz đang đông").into(),
                evidence: tr!(
                    "Access points on channel 6 report 58% airtime in use.",
                    "Các AP trên kênh 6 báo 58% thời gian phát sóng đang bị chiếm."
                )
                .into(),
                advice: tr!(
                    "Stay on 5 GHz when you can. It has more room and fewer neighbours.",
                    "Hãy dùng 5 GHz khi có thể. Băng tần này rộng hơn và ít mạng lân cận hơn."
                )
                .into(),
                confidence: 70,
            },
        ],
        pilot: tr!(
            "Watching · you are on the best access point",
            "Đang theo dõi · bạn đang dùng AP tốt nhất"
        )
        .into(),
        trials: vec![
            Trial {
                ssid: "Studio".into(),
                bssid: mac(0xca),
                band: Band::G5,
                rssi: -44,
                ping_ms: Some(15.0),
                down_mbps: Some(612.0),
                note: String::new(),
                winner: true,
            },
            Trial {
                ssid: "Studio".into(),
                bssid: mac(0xce),
                band: Band::G5,
                rssi: -51,
                ping_ms: Some(17.0),
                down_mbps: Some(540.0),
                note: String::new(),
                winner: false,
            },
            Trial {
                ssid: "Studio".into(),
                bssid: mac(0xc9),
                band: Band::G2,
                rssi: -47,
                ping_ms: Some(21.0),
                down_mbps: Some(142.0),
                note: String::new(),
                winner: false,
            },
        ],
        speeds: vec![
            SpeedResult {
                at: now - 86_400 * 2,
                network: "Studio".into(),
                band: "2.4 GHz".into(),
                ping_ms: Some(22.0),
                down_mbps: Some(138.0),
                up_mbps: Some(41.0),
            },
            SpeedResult {
                at: now - 3_600 * 5,
                network: "Studio".into(),
                band: "5 GHz".into(),
                ping_ms: Some(16.0),
                down_mbps: Some(587.0),
                up_mbps: Some(212.0),
            },
            SpeedResult {
                at: now - 420,
                network: "Studio".into(),
                band: "5 GHz".into(),
                ping_ms: Some(15.0),
                down_mbps: Some(624.0),
                up_mbps: Some(231.0),
            },
        ],
        events: vec![
            Event {
                at: now - 3_600 * 5,
                kind: EventKind::SpeedTest,
                text: tr!(
                    "Speed test on Studio: 587 Mbit/s down, 212 Mbit/s up",
                    "Đo tốc độ trên Studio: tải xuống 587 Mbit/s, tải lên 212 Mbit/s"
                )
                .into(),
                before: None,
                after: None,
            },
            Event {
                at: now - 3_600,
                kind: EventKind::FindFastest,
                text: tr!(
                    "Find fastest picked the 5 GHz access point (612 Mbit/s)",
                    "Tìm AP nhanh nhất đã chọn AP 5 GHz (612 Mbit/s)"
                )
                .into(),
                before: Some(142.0),
                after: Some(612.0),
            },
            Event {
                at: now - 1_800,
                kind: EventKind::Switched,
                text: tr!(
                    "Moved from 2.4 GHz to 5 GHz on Studio",
                    "Đã chuyển từ 2.4 GHz sang 5 GHz trên Studio"
                )
                .into(),
                before: Some(74.0),
                after: Some(94.0),
            },
            Event {
                at: now - 420,
                kind: EventKind::SpeedTest,
                text: tr!(
                    "Speed test on Studio: 624 Mbit/s down, 231 Mbit/s up",
                    "Đo tốc độ trên Studio: tải xuống 624 Mbit/s, tải lên 231 Mbit/s"
                )
                .into(),
                before: None,
                after: None,
            },
        ],
        ..Default::default()
    }
}
