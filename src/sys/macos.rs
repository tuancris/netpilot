//! Public macOS network APIs. Association is deliberately left to macOS.

use std::{
    collections::BTreeMap,
    ffi::{c_void, CStr, CString},
    io::Read,
    net::{IpAddr, Ipv4Addr},
    path::PathBuf,
    process::{Command, Stdio},
    ptr::{self, NonNull},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use objc2::{
    class, msg_send,
    rc::{autoreleasepool, Retained},
    runtime::AnyObject,
};

use crate::model::{Adapter, Band, Bss, Kind, Link, Mac, NetError, Phy};

#[link(name = "CoreWLAN", kind = "framework")]
#[link(name = "CoreLocation", kind = "framework")]
#[link(name = "Foundation", kind = "framework")]
extern "C" {}

#[link(name = "SystemConfiguration", kind = "framework")]
extern "C" {
    fn SCDynamicStoreCopyValue(store: *const c_void, key: *const AnyObject) -> *const AnyObject;
}

pub fn wifi_is_primary() -> bool {
    false
}

pub fn can_switch() -> bool {
    false
}

pub fn connect(_: &str, _: &str, _: Option<Mac>) -> Result<(), NetError> {
    Err(NetError::Unsupported)
}

pub(crate) unsafe fn text(value: &str) -> Retained<AnyObject> {
    let value = CString::new(value.replace('\0', " ")).expect("NUL removed");
    msg_send![class!(NSString), stringWithUTF8String: value.as_ptr()]
}

unsafe fn string(value: &AnyObject) -> Option<String> {
    let bytes: *const libc::c_char = msg_send![value, UTF8String];
    NonNull::new(bytes.cast_mut()).map(|value| {
        CStr::from_ptr(value.as_ptr())
            .to_string_lossy()
            .into_owned()
    })
}

unsafe fn wifi_interface() -> Option<Retained<AnyObject>> {
    let client: Retained<AnyObject> = msg_send![class!(CWWiFiClient), sharedWiFiClient];
    let interface: Option<Retained<AnyObject>> = msg_send![&*client, interface];
    interface.filter(|interface| msg_send![&**interface, powerOn])
}

unsafe fn channel(object: &AnyObject) -> (Option<u32>, Band, u16) {
    let channel: Option<Retained<AnyObject>> = msg_send![object, wlanChannel];
    let Some(channel) = channel else {
        return (None, Band::Unknown, 0);
    };
    let number: isize = msg_send![&*channel, channelNumber];
    let band: isize = msg_send![&*channel, channelBand];
    let width: isize = msg_send![&*channel, channelWidth];
    (
        u32::try_from(number).ok().filter(|&n| n > 0),
        match band {
            1 => Band::G2,
            2 => Band::G5,
            3 => Band::G6,
            _ => Band::Unknown,
        },
        match width {
            1 => 20,
            2 => 40,
            3 => 80,
            4 => 160,
            5 => 320,
            _ => 0,
        },
    )
}

pub fn wifi_link() -> Result<Option<Link>, NetError> {
    autoreleasepool(|_| unsafe {
        let interface = wifi_interface().ok_or(NetError::NoWifi)?;
        let rssi: isize = msg_send![&*interface, rssiValue];
        let tx: f64 = msg_send![&*interface, transmitRate];
        let ssid: Option<Retained<AnyObject>> = msg_send![&*interface, ssid];
        let bssid: Option<Retained<AnyObject>> = msg_send![&*interface, bssid];
        let Some(ssid) = ssid.as_deref().and_then(|value| string(value)) else {
            return if rssi < 0 || tx > 0.0 {
                Err(NetError::Location)
            } else {
                Ok(None)
            };
        };
        let bssid = bssid
            .as_deref()
            .and_then(|value| string(value))
            .and_then(|value| Mac::parse(&value))
            .ok_or(NetError::Location)?;
        let mode: isize = msg_send![&*interface, activePHYMode];
        let (channel, band, _) = channel(&interface);
        Ok(Some(Link {
            ssid,
            bssid,
            channel,
            band,
            rssi: (rssi < 0).then_some(rssi as i32),
            tx_mbps: (tx > 0.0).then_some(tx),
            phy: match mode {
                1..=3 => Phy::Legacy,
                4 => Phy::N,
                5 => Phy::Ac,
                6 => Phy::Ax,
                7 => Phy::Be,
                _ => Phy::Unknown,
            },
            ..Link::default()
        }))
    })
}

pub fn scan(fresh: bool) -> Result<Vec<Bss>, NetError> {
    autoreleasepool(|_| unsafe {
        let interface = wifi_interface().ok_or(NetError::NoWifi)?;
        let set: Option<Retained<AnyObject>> = if fresh {
            let mut error = ptr::null_mut::<AnyObject>();
            let set = msg_send![&*interface, scanForNetworksWithSSID: ptr::null::<AnyObject>(), error: &mut error as *mut *mut AnyObject];
            if let Some(error) = error.as_ref() {
                if matches!(wifi_link(), Err(NetError::Location)) {
                    return Err(NetError::Location);
                }
                let description: Retained<AnyObject> = msg_send![error, localizedDescription];
                return Err(NetError::Failed(
                    string(&description).unwrap_or_else(|| "Wi-Fi scan failed".into()),
                ));
            }
            set
        } else {
            msg_send![&*interface, cachedScanResults]
        };
        let Some(set) = set else {
            return Ok(Vec::new());
        };
        let list: Retained<AnyObject> = msg_send![&*set, allObjects];
        let count: usize = msg_send![&*list, count];
        let mut results = Vec::new();
        for i in 0..count {
            let ap: Retained<AnyObject> = msg_send![&*list, objectAtIndex: i];
            let bssid: Option<Retained<AnyObject>> = msg_send![&*ap, bssid];
            let Some(bssid) = bssid
                .as_deref()
                .and_then(|value| string(value))
                .and_then(|value| Mac::parse(&value))
            else {
                continue;
            };
            let ssid: Option<Retained<AnyObject>> = msg_send![&*ap, ssid];
            let rssi: isize = msg_send![&*ap, rssiValue];
            let open: bool = msg_send![&*ap, supportsSecurity: 0isize];
            let (channel, band, width) = channel(&ap);
            results.push(Bss {
                bssid,
                ssid: ssid
                    .as_deref()
                    .and_then(|value| string(value))
                    .unwrap_or_default(),
                rssi: rssi as i32,
                band,
                width,
                channel,
                secure: !open,
                ..Bss::default()
            });
        }
        if count > 0 && results.is_empty() {
            Err(NetError::Location)
        } else {
            Ok(results)
        }
    })
}

/// The copied SystemConfiguration value is a toll-free bridged NSDictionary.
unsafe fn network_state(key: &str) -> Option<Retained<AnyObject>> {
    let key = text(key);
    let value = SCDynamicStoreCopyValue(ptr::null(), &*key);
    Retained::from_raw(value.cast_mut())
}

unsafe fn property(state: Option<&AnyObject>, key: &str) -> Option<String> {
    let state = state?;
    let key = text(key);
    let value: Option<Retained<AnyObject>> = msg_send![state, objectForKey: &*key];
    value.as_deref().and_then(|value| string(value))
}

struct Interfaces(*mut libc::ifaddrs);

impl Drop for Interfaces {
    fn drop(&mut self) {
        unsafe { libc::freeifaddrs(self.0) };
    }
}

pub fn adapters() -> Vec<Adapter> {
    autoreleasepool(|_| unsafe {
        let ipv4 = network_state("State:/Network/Global/IPv4");
        let ipv6 = network_state("State:/Network/Global/IPv6");
        // A tunnel can be the primary interface. SystemConfiguration may report
        // a split tunnel as secondary; active VPN interfaces remain visible.
        let primary = property(ipv4.as_deref(), "PrimaryInterface")
            .or_else(|| property(ipv6.as_deref(), "PrimaryInterface"));
        let gateways: Vec<IpAddr> = [ipv4.as_deref(), ipv6.as_deref()]
            .into_iter()
            .filter_map(|state| property(state, "Router")?.split('%').next()?.parse().ok())
            .collect();
        let wifi = wifi_interface().and_then(|interface| {
            let name: Option<Retained<AnyObject>> = msg_send![&*interface, interfaceName];
            name.as_deref().and_then(|value| string(value))
        });
        let mut head = ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 || head.is_null() {
            return Vec::new();
        }
        let interfaces = Interfaces(head);
        let mut by_name = BTreeMap::new();
        let mut next = interfaces.0;
        while let Some(entry) = next.as_ref() {
            next = entry.ifa_next;
            if entry.ifa_name.is_null() || entry.ifa_flags & libc::IFF_LOOPBACK as u32 != 0 {
                continue;
            }
            let name = CStr::from_ptr(entry.ifa_name)
                .to_string_lossy()
                .into_owned();
            let a = by_name.entry(name.clone()).or_insert_with(|| Adapter {
                id: name.clone(),
                name: name.clone(),
                kind: if wifi.as_ref() == Some(&name) {
                    Kind::Wifi
                } else if super::looks_like_vpn(&name) {
                    Kind::Vpn
                } else if name.starts_with("en") {
                    Kind::Ethernet
                } else {
                    Kind::Other
                },
                up: entry.ifa_flags & libc::IFF_UP as u32 != 0,
                primary: primary.as_ref() == Some(&name),
                ..Adapter::default()
            });
            let Some(address) = entry.ifa_addr.as_ref() else {
                continue;
            };
            match i32::from(address.sa_family) {
                libc::AF_INET => {
                    let sin = &*entry.ifa_addr.cast::<libc::sockaddr_in>();
                    let ip = Ipv4Addr::from(sin.sin_addr.s_addr.to_ne_bytes());
                    a.autoconfig |= ip.is_link_local();
                    a.ipv4.push(ip.to_string());
                }
                libc::AF_INET6 => a.ipv6 += 1,
                libc::AF_LINK => {
                    if let Some(data) = entry.ifa_data.cast::<libc::if_data>().as_ref() {
                        a.rx_bytes = u64::from(data.ifi_ibytes);
                        a.tx_bytes = u64::from(data.ifi_obytes);
                        if data.ifi_baudrate != 0 {
                            a.link_bps = Some(u64::from(data.ifi_baudrate));
                        }
                    }
                }
                _ => {}
            }
            if a.primary && a.gateways.is_empty() {
                a.gateways.clone_from(&gateways);
            }
        }
        by_name.into_values().collect()
    })
}

pub fn ping(ip: IpAddr, timeout: Duration) -> Option<f64> {
    let program = if ip.is_ipv4() {
        "/sbin/ping"
    } else {
        "/sbin/ping6"
    };
    let output = Command::new(program)
        .args(["-n", "-c", "1", "-W"])
        .arg(timeout.as_millis().to_string())
        .arg(ip.to_string())
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .split("time=")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

pub fn default_data_dir() -> PathBuf {
    user_home().join("Library/Application Support/NetPilot")
}

fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

/// macOS compresses idle memory on its own.
#[allow(dead_code)]
pub fn trim_memory() {}

pub fn prefers_vietnamese() -> bool {
    autoreleasepool(|_| unsafe {
        let languages: Retained<AnyObject> = msg_send![class!(NSLocale), preferredLanguages];
        let first: Option<Retained<AnyObject>> = msg_send![&*languages, firstObject];
        first
            .as_deref()
            .and_then(|value| string(value))
            .is_some_and(|s| s.starts_with("vi"))
    })
}

pub fn open_url(url: &str) {
    let _ = Command::new("/usr/bin/open").arg(url).spawn();
}

pub fn open_location_settings() {
    open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_LocationServices");
}

fn login_item() -> PathBuf {
    user_home().join("Library/LaunchAgents/io.github.tuancris.netpilot.plist")
}

pub fn autostart() -> bool {
    login_item().is_file()
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    let path = login_item();
    if !on {
        return match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        };
    }
    let binary = std::env::current_exe().map_err(|e| e.to_string())?;
    let bundle = binary
        .ancestors()
        .nth(3)
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or("Move NetPilot.app to Applications before enabling login start.")?;
    let bundle = bundle
        .to_string_lossy()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n\
         <key>Label</key><string>io.github.tuancris.netpilot</string>\n\
         <key>RunAtLoad</key><true/>\n<key>LimitLoadToSessionType</key><string>Aqua</string>\n\
         <key>ProgramArguments</key><array><string>/usr/bin/open</string><string>{bundle}</string>\
         <string>--args</string><string>--tray</string></array>\n</dict></plist>\n"
    );
    let dir = path.parent().expect("login item has a parent");
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, plist)
        .and_then(|()| std::fs::rename(&temporary, path))
        .map_err(|e| e.to_string())
}

fn curl() -> Command {
    let mut command = Command::new("/usr/bin/curl");
    command.args([
        "-q",
        "--proto",
        "=https",
        "--silent",
        "--fail",
        "--connect-timeout",
        "4",
    ]);
    command
}

pub fn http_get(url: &str, max: usize) -> Result<Vec<u8>, String> {
    let mut child = curl()
        .args(["--max-time", "15", "--max-filesize"])
        .arg(max.to_string())
        .args([
            "--user-agent",
            concat!("NetPilot/", env!("CARGO_PKG_VERSION")),
        ])
        .arg("--")
        .arg(url)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut body = Vec::new();
    let result = child
        .stdout
        .take()
        .expect("piped curl stdout")
        .take(max as u64 + 1)
        .read_to_end(&mut body);
    if result.is_err() || body.len() > max {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    result.map_err(|e| e.to_string())?;
    if body.len() > max {
        return Err("Response too large".into());
    }
    if !status.success() {
        return Err(format!("GitHub request failed ({status})."));
    }
    Ok(body)
}

fn seconds_left(deadline: Instant) -> String {
    format!(
        "{:.3}",
        deadline
            .saturating_duration_since(Instant::now())
            .as_secs_f64()
            .max(0.001)
    )
}

pub fn http_download(url: &str, deadline: Instant, counter: &AtomicU64) -> Result<(), String> {
    let mut child = curl()
        .args(["--max-time", &seconds_left(deadline), "--", url])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().expect("piped curl stdout");
    let mut buffer = [0; 16 * 1024];
    let result = loop {
        match stdout.read(&mut buffer) {
            Ok(0) => break Ok(()),
            Ok(n) => {
                counter.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(error) => break Err(error.to_string()),
        }
    };
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    result?;
    if status.success() || status.code() == Some(28) {
        Ok(())
    } else {
        Err(status.to_string())
    }
}

pub fn http_upload(url: &str, deadline: Instant, counter: &AtomicU64) -> Result<(), String> {
    let output = curl()
        .args([
            "--max-time",
            &seconds_left(deadline),
            "--http1.1",
            "--request",
            "POST",
            "--header",
            "Content-Type: application/octet-stream",
            "--upload-file",
            "/dev/zero",
            "--output",
            "/dev/null",
            "--write-out",
            "%{size_upload}",
            "--",
            url,
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() && output.status.code() != Some(28) {
        return Err(output.status.to_string());
    }
    let sent = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<u64>()
        .map_err(|e| e.to_string())?;
    counter.fetch_add(sent, Ordering::Relaxed);
    Ok(())
}

pub fn is_installed() -> bool {
    true
}

/// macOS updates are installed from the disk image; open the release page.
pub fn install_update(update: &crate::updates::Update) -> Result<(), String> {
    open_url(&update.page);
    Err("Opened the release page. Drag the new NetPilot into Applications.".into())
}

pub fn cleanup_after_update() {}
