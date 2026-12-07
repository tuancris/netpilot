//! Turns measurements into plain-language findings.
//!
//! Each rule needs evidence from at least two layers before blaming one:
//! a slow Internet with a fast gateway points upstream, a slow gateway with
//! a strong signal points at a congested access point, and so on. When the
//! data is missing the rule stays silent instead of guessing.

use crate::{i18n::tr, model::Kind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Good,
    Info,
    Warn,
    Bad,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::Good => tr!("OK", "Tốt"),
            Level::Info => tr!("Note", "Lưu ý"),
            Level::Warn => tr!("Warning", "Cảnh báo"),
            Level::Bad => tr!("Problem", "Sự cố"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub level: Level,
    pub title: String,
    pub evidence: String,
    pub advice: String,
    /// 0..=100
    pub confidence: u8,
}

#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub wifi: bool,
    pub kind: Option<Kind>,
    pub rssi: Option<i32>,
    pub band_2ghz: bool,
    pub busy_pct: Option<u8>,
    pub stations: Option<u16>,
    pub gateway_ms: Option<f64>,
    pub internet_ms: Option<f64>,
    pub loss_pct: Option<f64>,
    pub gateway_loss_pct: Option<f64>,
    pub jitter_ms: Option<f64>,
    pub dns_ms: Option<f64>,
    pub link_mbps: Option<f64>,
    pub has_ip: bool,
    pub self_assigned: bool,
    pub has_gateway: bool,
    pub vpn: bool,
    pub better_ap: Option<(String, f64)>,
    pub samples: usize,
}

fn f(level: Level, confidence: u8, title: &str, evidence: String, advice: &str) -> Finding {
    Finding {
        level,
        title: title.into(),
        evidence,
        advice: advice.into(),
        confidence,
    }
}

pub fn run(x: &Facts) -> Vec<Finding> {
    let mut out = Vec::new();

    if x.kind.is_none() {
        out.push(f(
            Level::Bad,
            90,
            tr!("Not connected", "Chưa kết nối mạng"),
            tr!(
                "No adapter carries a default route.",
                "Không có card mạng nào giữ tuyến mặc định."
            )
            .into(),
            tr!(
                "Connect to Wi-Fi or plug in a cable.",
                "Kết nối Wi-Fi hoặc cắm dây mạng."
            ),
        ));
        return out;
    }
    if x.self_assigned || !x.has_ip {
        out.push(f(
            Level::Bad,
            85,
            tr!("No IP address from the router (DHCP)", "Router không cấp địa chỉ IP (DHCP)"),
            tr!("The adapter has a self-assigned 169.254.x.x address.", "Card mạng đang dùng địa chỉ tự gán 169.254.x.x.").into(),
            tr!(
                "Reconnect to the network. If it keeps happening, the router's address pool may be full: tell the network admin.",
                "Kết nối lại mạng. Nếu vẫn lỗi, có thể router đã hết địa chỉ cấp phát: báo quản trị mạng."
            ),
        ));
        return out;
    }
    if x.samples < 3 {
        out.push(f(
            Level::Info,
            50,
            tr!("Measuring…", "Đang đo…"),
            tr!("Waiting for a few probe rounds.", "Đang chờ vài lượt đo.").into(),
            "",
        ));
        return out;
    }

    let internet_down = x.loss_pct.is_some_and(|l| l >= 99.0);
    let gateway_ok = x.gateway_ms.is_some();

    if internet_down {
        if gateway_ok {
            out.push(f(
                Level::Bad,
                80,
                tr!("Router reachable, Internet is not", "Tới được router nhưng không vào được Internet"),
                format!("{}: {:.0} ms · Internet: {}", tr!("Gateway", "Gateway"), x.gateway_ms.unwrap_or(0.0), tr!("no answer", "không phản hồi")),
                tr!(
                    "The problem is beyond your computer: the modem, the provider, a captive portal (hotel / café login page) or a firewall.",
                    "Lỗi nằm ngoài máy bạn: modem, nhà mạng, trang đăng nhập Wi-Fi (khách sạn, quán cà phê) hoặc tường lửa."
                ),
            ));
        } else {
            out.push(f(
                Level::Bad,
                70,
                tr!(
                    "No connection beyond this computer",
                    "Không ra được khỏi máy"
                ),
                tr!(
                    "Neither the router nor the Internet answers.",
                    "Cả router lẫn Internet đều không phản hồi."
                )
                .into(),
                tr!(
                    "Reconnect to the network or restart the router.",
                    "Kết nối lại mạng hoặc khởi động lại router."
                ),
            ));
        }
        return out;
    }

    if x.wifi {
        if let Some(rssi) = x.rssi {
            if rssi <= -75 {
                out.push(f(
                    Level::Bad,
                    85,
                    tr!("Weak Wi-Fi signal", "Sóng Wi-Fi yếu"),
                    format!("{rssi} dBm"),
                    tr!(
                        "Move closer to the access point, or switch to a nearer one on the Wi-Fi screen.",
                        "Lại gần bộ phát hơn, hoặc chuyển sang AP gần hơn ở màn Wi-Fi."
                    ),
                ));
            } else if rssi <= -67 {
                out.push(f(
                    Level::Warn,
                    70,
                    tr!("Fair Wi-Fi signal", "Sóng Wi-Fi trung bình"),
                    format!("{rssi} dBm"),
                    tr!(
                        "Speed drops noticeably below about -67 dBm.",
                        "Tốc độ giảm rõ khi sóng dưới khoảng -67 dBm."
                    ),
                ));
            }
        }
        if x.band_2ghz {
            out.push(f(
                Level::Info,
                60,
                tr!("Connected on 2.4 GHz", "Đang dùng băng 2.4 GHz"),
                tr!("2.4 GHz is slower and shared with neighbours and Bluetooth.", "2.4 GHz chậm hơn và bị nhiễu bởi hàng xóm, Bluetooth.").into(),
                tr!(
                    "If the same network has a 5 GHz access point in range, it is usually much faster.",
                    "Nếu mạng này có AP 5 GHz trong vùng phủ, tốc độ thường nhanh hơn nhiều."
                ),
            ));
        }
        if let Some(busy) = x.busy_pct {
            if busy >= 60 {
                out.push(f(
                    Level::Warn,
                    75,
                    tr!(
                        "The access point's channel is crowded",
                        "Kênh của AP đang rất bận"
                    ),
                    format!(
                        "{} {busy}%{}",
                        tr!("airtime busy", "thời gian phát bận"),
                        x.stations
                            .map(|s| format!(" · {s} {}", tr!("devices", "thiết bị")))
                            .unwrap_or_default()
                    ),
                    tr!(
                        "Another access point or a less busy time of day helps.",
                        "Chuyển AP khác hoặc dùng vào lúc ít người hơn."
                    ),
                ));
            }
        }
    }

    let strong = !x.wifi || x.rssi.is_some_and(|r| r > -67);
    match (x.gateway_ms, x.internet_ms) {
        (Some(g), _) if g >= 40.0 && strong => out.push(f(
            Level::Warn,
            70,
            tr!("Slow inside the local network", "Mạng nội bộ chậm"),
            format!("{} {g:.0} ms {}", tr!("Router answers in", "Router phản hồi sau"), tr!("with a good signal", "dù sóng tốt")),
            tr!(
                "The access point or local network is congested or there is interference. Other devices may be downloading heavily.",
                "AP hoặc mạng nội bộ đang nghẽn hoặc bị nhiễu. Có thể máy khác đang tải nặng."
            ),
        )),
        (Some(g), Some(i)) if i >= 120.0 && g < 20.0 => out.push(f(
            Level::Warn,
            70,
            tr!("Slow beyond the router", "Chậm ở phía sau router"),
            format!("Gateway {g:.0} ms · Internet {i:.0} ms"),
            tr!(
                "Your Wi-Fi is fine; the delay is in the provider, the office uplink, or traffic shaping (QoS).",
                "Wi-Fi của bạn ổn; độ trễ nằm ở nhà mạng, đường truyền của công ty hoặc chính sách giới hạn (QoS)."
            ),
        )),
        _ => {}
    }

    if let Some(loss) = x.loss_pct {
        if loss >= 3.0 {
            let local = x.gateway_loss_pct.is_some_and(|g| g >= loss * 0.6);
            out.push(f(
                if loss >= 10.0 {
                    Level::Bad
                } else {
                    Level::Warn
                },
                65,
                tr!("Packet loss", "Mất gói tin"),
                format!(
                    "{loss:.0}% {}",
                    if local {
                        tr!("(also to the router)", "(mất cả tới router)")
                    } else {
                        ""
                    }
                ),
                if local {
                    tr!(
                        "Loss starts on the Wi-Fi link: interference or weak signal.",
                        "Mất gói từ đoạn Wi-Fi: do nhiễu hoặc sóng yếu."
                    )
                } else {
                    tr!(
                        "Loss happens upstream of the router.",
                        "Mất gói ở phía sau router."
                    )
                },
            ));
        }
    }

    if let Some(j) = x.jitter_ms {
        if j >= 30.0 {
            out.push(f(
                Level::Warn,
                60,
                tr!("Unstable latency (jitter)", "Độ trễ dao động mạnh (jitter)"),
                format!("{j:.0} ms"),
                tr!("Calls and games will stutter. Often caused by a busy access point or interference.", "Gọi video và chơi game sẽ giật. Thường do AP quá tải hoặc nhiễu."),
            ));
        }
    }

    if let Some(d) = x.dns_ms {
        if d >= 300.0 {
            out.push(f(
                Level::Warn,
                55,
                tr!("Slow name lookups (DNS)", "Phân giải tên miền chậm (DNS)"),
                format!("{d:.0} ms"),
                tr!(
                    "Pages take long to start loading. On your own network you can try another DNS server; at work, tell IT.",
                    "Trang web bắt đầu tải chậm. Ở nhà có thể đổi DNS; ở công ty hãy báo IT."
                ),
            ));
        }
    }

    if x.vpn {
        out.push(f(
            Level::Info,
            90,
            tr!("VPN is active", "Đang bật VPN"),
            tr!("Traffic takes a detour through the VPN server.", "Lưu lượng đi vòng qua máy chủ VPN.").into(),
            tr!("Latency to the Internet includes the VPN. NetPilot does not switch access points while it is on.", "Độ trễ đã bao gồm VPN. NetPilot không tự chuyển AP khi VPN đang bật."),
        ));
    }

    if let Some((name, gain)) = &x.better_ap {
        out.push(f(
            Level::Info,
            65,
            tr!(
                "A better access point is in range",
                "Có AP tốt hơn trong vùng phủ"
            ),
            format!(
                "{name}: +{gain:.0} {}",
                tr!("points (predicted)", "điểm (dự đoán)")
            ),
            tr!(
                "Switch to it on the Wi-Fi screen, or turn on Autopilot in Settings.",
                "Chuyển ở màn Wi-Fi, hoặc bật Tự động trong Cài đặt."
            ),
        ));
    }

    if !out.iter().any(|f| f.level >= Level::Warn) {
        out.insert(
            0,
            f(
                Level::Good,
                80,
                tr!("Connection looks healthy", "Kết nối ổn định"),
                format!(
                    "{}{}",
                    x.internet_ms
                        .map(|i| format!("Internet {i:.0} ms"))
                        .unwrap_or_default(),
                    x.loss_pct
                        .map(|l| format!(" · {} {l:.0}%", tr!("loss", "mất gói")))
                        .unwrap_or_default()
                ),
                "",
            ),
        );
    }
    out.sort_by(|a, b| b.level.cmp(&a.level));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Facts {
        Facts {
            wifi: true,
            kind: Some(Kind::Wifi),
            rssi: Some(-50),
            gateway_ms: Some(3.0),
            internet_ms: Some(20.0),
            loss_pct: Some(0.0),
            jitter_ms: Some(2.0),
            dns_ms: Some(20.0),
            has_ip: true,
            has_gateway: true,
            samples: 10,
            ..Facts::default()
        }
    }

    fn titles(x: &Facts) -> Vec<String> {
        run(x).into_iter().map(|f| f.title).collect()
    }

    #[test]
    fn healthy() {
        let r = run(&base());
        assert_eq!(r[0].level, Level::Good);
    }

    #[test]
    fn localises_the_problem() {
        let upstream = Facts {
            internet_ms: Some(300.0),
            ..base()
        };
        assert!(titles(&upstream)
            .iter()
            .any(|t| t.contains("beyond the router") || t.contains("sau router")));

        let local = Facts {
            gateway_ms: Some(80.0),
            ..base()
        };
        assert!(titles(&local)
            .iter()
            .any(|t| t.contains("local network") || t.contains("nội bộ")));

        // Slow gateway with a weak signal is a signal problem, not congestion.
        let weak = Facts {
            gateway_ms: Some(80.0),
            rssi: Some(-80),
            ..base()
        };
        let t = titles(&weak);
        assert!(t.iter().any(|t| t.contains("Weak") || t.contains("yếu")));
        assert!(!t
            .iter()
            .any(|t| t.contains("local network") || t.contains("nội bộ")));
    }

    #[test]
    fn offline_cases() {
        let portal = Facts {
            loss_pct: Some(100.0),
            internet_ms: None,
            ..base()
        };
        assert_eq!(run(&portal)[0].level, Level::Bad);
        let dhcp = Facts {
            self_assigned: true,
            ..base()
        };
        assert!(run(&dhcp)[0].title.contains("DHCP"));
        let none = Facts {
            kind: None,
            ..base()
        };
        assert_eq!(run(&none).len(), 1);
    }
}
