//! Windows backend: Native Wi-Fi (wlanapi), IP Helper, ICMP, WinHTTP, registry.

use std::{
    ffi::{c_void, OsStr, OsString},
    mem,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicU64, Ordering},
        Condvar, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use windows_sys::{
    core::GUID,
    Win32::{
        Foundation::{ERROR_SUCCESS, HANDLE, INVALID_HANDLE_VALUE},
        Globalization::GetUserDefaultUILanguage,
        NetworkManagement::{
            IpHelper::*,
            Ndis::{IfOperStatusUp, NDIS_OBJECT_HEADER},
            WiFi::*,
        },
        Networking::{
            WinHttp::*,
            WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6},
        },
        System::Registry::*,
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    },
};

use crate::{
    i18n::tr,
    model::{channel_from_mhz, Adapter, Band, Bss, Kind, Link, Mac, NetError, Phy},
};

pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(Some(0)).collect()
}

fn from_wide(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    OsString::from_wide(&buffer[..end])
        .to_string_lossy()
        .into_owned()
}

unsafe fn from_pwstr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    while *p.add(len) != 0 {
        len += 1;
    }
    from_wide(std::slice::from_raw_parts(p, len))
}

/// Give memory that is not in use back to Windows. Called while the window
/// is hidden; pages come back on demand when the window opens again.
pub fn trim_memory() {
    unsafe {
        windows_sys::Win32::System::Memory::HeapCompact(
            windows_sys::Win32::System::Memory::GetProcessHeap(),
            0,
        );
        windows_sys::Win32::System::Threading::SetProcessWorkingSetSize(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
        );
    }
}

pub fn prefers_vietnamese() -> bool {
    (unsafe { GetUserDefaultUILanguage() } & 0x3FF) == 0x2A
}

pub fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("AppData").join("Local"))
        })
        .unwrap_or_else(std::env::temp_dir)
        .join("NetPilot")
}

// ----- Native Wi-Fi -------------------------------------------------------------

const ERROR_ACCESS_DENIED: u32 = 5;

struct Wlan(HANDLE);

// The WLAN client handle may be used from any thread.
unsafe impl Send for Wlan {}
unsafe impl Sync for Wlan {}

/// Scan completions counted by the notification callback.
static SCANS: AtomicU64 = AtomicU64::new(0);
static SCAN_SIGNAL: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

unsafe extern "system" fn on_notification(data: *mut L2_NOTIFICATION_DATA, _: *mut c_void) {
    if data.is_null() {
        return;
    }
    let data = &*data;
    if data.NotificationSource == WLAN_NOTIFICATION_SOURCE_ACM
        && (data.NotificationCode == wlan_notification_acm_scan_complete as u32
            || data.NotificationCode == wlan_notification_acm_scan_fail as u32)
    {
        SCANS.fetch_add(1, Ordering::SeqCst);
        // Never block inside the callback; notify and return.
        SCAN_SIGNAL.1.notify_all();
    }
}

fn wlan() -> Result<HANDLE, NetError> {
    static HANDLE_: OnceLock<Option<Wlan>> = OnceLock::new();
    let h = HANDLE_.get_or_init(|| unsafe {
        let mut version = 0u32;
        let mut handle: HANDLE = null_mut();
        if WlanOpenHandle(2, null(), &mut version, &mut handle) != ERROR_SUCCESS {
            return None;
        }
        WlanRegisterNotification(
            handle,
            WLAN_NOTIFICATION_SOURCE_ACM,
            1,
            Some(on_notification),
            null(),
            null(),
            null_mut(),
        );
        Some(Wlan(handle))
    });
    // WlanOpenHandle fails when the WLAN AutoConfig service is absent (no Wi-Fi hardware).
    h.as_ref().map(|w| w.0).ok_or(NetError::NoWifi)
}

fn wlan_error(code: u32) -> NetError {
    match code {
        ERROR_ACCESS_DENIED => NetError::Location,
        _ => NetError::Failed(format!(
            "WLAN {}",
            std::io::Error::from_raw_os_error(code as i32)
        )),
    }
}

struct WlanMem<T>(*mut T);

impl<T> Drop for WlanMem<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WlanFreeMemory(self.0.cast()) };
        }
    }
}

/// First Wi-Fi interface, preferring a connected one.
fn interface() -> Result<GUID, NetError> {
    let h = wlan()?;
    let primary = default_route_index();
    unsafe {
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
        let rc = WlanEnumInterfaces(h, null(), &mut list);
        let list = WlanMem(list);
        if rc != ERROR_SUCCESS {
            return Err(wlan_error(rc));
        }
        let count = (*list.0).dwNumberOfItems as usize;
        let items = std::slice::from_raw_parts((*list.0).InterfaceInfo.as_ptr(), count);
        items
            .iter()
            .find(|i| primary.is_some() && interface_index(&i.InterfaceGuid) == primary)
            .or_else(|| {
                items
                    .iter()
                    .find(|i| i.isState == wlan_interface_state_connected)
            })
            .or_else(|| items.first())
            .map(|i| i.InterfaceGuid)
            .ok_or(NetError::NoWifi)
    }
}

fn interface_index(guid: &GUID) -> Option<u32> {
    unsafe {
        let mut luid: windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH = mem::zeroed();
        let mut index = 0;
        if ConvertInterfaceGuidToLuid(guid, &mut luid) == ERROR_SUCCESS
            && ConvertInterfaceLuidToIndex(&luid, &mut index) == ERROR_SUCCESS
        {
            Some(index)
        } else {
            None
        }
    }
}

pub fn wifi_is_primary() -> bool {
    let Some(primary) = default_route_index() else {
        return false;
    };
    interface().ok().and_then(|guid| interface_index(&guid)) == Some(primary)
}

fn ssid_text(s: &DOT11_SSID) -> String {
    let len = (s.uSSIDLength as usize).min(32);
    String::from_utf8_lossy(&s.ucSSID[..len]).into_owned()
}

fn phy_from(t: DOT11_PHY_TYPE) -> Phy {
    match t {
        x if x == dot11_phy_type_eht => Phy::Be,
        x if x == dot11_phy_type_he => Phy::Ax,
        x if x == dot11_phy_type_vht => Phy::Ac,
        x if x == dot11_phy_type_ht => Phy::N,
        x if x == dot11_phy_type_ofdm
            || x == dot11_phy_type_erp
            || x == dot11_phy_type_hrdsss
            || x == dot11_phy_type_dsss =>
        {
            Phy::Legacy
        }
        _ => Phy::Unknown,
    }
}

fn auth_label(a: i32) -> &'static str {
    match a {
        1 => "Open",
        2 => "WEP",
        3 => "WPA-Enterprise",
        4 => "WPA-Personal",
        6 => "WPA2-Enterprise",
        7 => "WPA2-Personal",
        8 | 11 => "WPA3-Enterprise",
        9 => "WPA3-Personal",
        10 => "OWE",
        _ => "",
    }
}

unsafe fn query<T: Copy>(h: HANDLE, guid: &GUID, opcode: WLAN_INTF_OPCODE) -> Result<T, u32> {
    let mut size = 0u32;
    let mut data: *mut c_void = null_mut();
    let rc = WlanQueryInterface(h, guid, opcode, null(), &mut size, &mut data, null_mut());
    let data = WlanMem(data);
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    if (size as usize) < mem::size_of::<T>() || data.0.is_null() {
        return Err(87);
    }
    Ok(std::ptr::read_unaligned(data.0 as *const T))
}

/// Raw BSS entries (no scan) with their information elements.
unsafe fn bss_entries(
    h: HANDLE,
    guid: &GUID,
    ssid: Option<&DOT11_SSID>,
) -> Result<Vec<(WLAN_BSS_ENTRY, Vec<u8>)>, NetError> {
    let mut list: *mut WLAN_BSS_LIST = null_mut();
    let rc = WlanGetNetworkBssList(
        h,
        guid,
        ssid.map_or(null(), |s| s as *const _),
        if ssid.is_some() {
            dot11_BSS_type_infrastructure
        } else {
            dot11_BSS_type_any
        },
        0,
        null(),
        &mut list,
    );
    let list = WlanMem(list);
    if rc != ERROR_SUCCESS {
        return Err(wlan_error(rc));
    }
    let count = (*list.0).dwNumberOfItems as usize;
    let base = (*list.0).wlanBssEntries.as_ptr();
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let entry = base.add(i);
        let ies = std::slice::from_raw_parts(
            (entry as *const u8).add((*entry).ulIeOffset as usize),
            (*entry).ulIeSize as usize,
        )
        .to_vec();
        out.push((std::ptr::read(entry), ies));
    }
    Ok(out)
}

pub fn wifi_link() -> Result<Option<Link>, NetError> {
    let h = wlan()?;
    let guid = interface()?;
    unsafe {
        let attrs: WLAN_CONNECTION_ATTRIBUTES = match query(h, &guid, wlan_intf_opcode_current_connection) {
            Ok(a) => a,
            // Not connected.
            Err(rc) if rc == 0x139F /* ERROR_INVALID_STATE */ => return Ok(None),
            Err(rc) => return Err(wlan_error(rc)),
        };
        if attrs.isState != wlan_interface_state_connected {
            return Ok(None);
        }
        let assoc = attrs.wlanAssociationAttributes;
        let bssid = Mac(assoc.dot11Bssid);
        let ssid = ssid_text(&assoc.dot11Ssid);
        if ssid.is_empty() && bssid.is_zero() {
            // Windows 11 hides both without Location access.
            return Err(NetError::Location);
        }
        let rssi = query::<i32>(h, &guid, wlan_intf_opcode_rssi)
            .ok()
            .filter(|r| *r < 0);
        let channel_no = query::<u32>(h, &guid, wlan_intf_opcode_channel_number).ok();
        // Frequency (and so the band) from our own entry in the BSS cache.
        let entry = bss_entries(h, &guid, Some(&assoc.dot11Ssid))
            .ok()
            .and_then(|list| {
                list.into_iter()
                    .find(|(e, _)| e.dot11Bssid == assoc.dot11Bssid)
            });
        let mhz = entry.as_ref().map(|(e, _)| e.ulChCenterFrequency / 1000);
        let band = mhz.map(Band::from_mhz).unwrap_or(match channel_no {
            Some(1..=14) => Band::G2,
            Some(_) => Band::G5,
            None => Band::Unknown,
        });
        Ok(Some(Link {
            ssid,
            bssid,
            profile: from_wide(&attrs.strProfileName),
            rssi,
            quality: Some(assoc.wlanSignalQuality),
            channel: mhz.and_then(channel_from_mhz).or(channel_no),
            band,
            phy: phy_from(assoc.dot11PhyType),
            rx_mbps: (assoc.ulRxRate > 0).then(|| f64::from(assoc.ulRxRate) / 1000.0),
            tx_mbps: (assoc.ulTxRate > 0).then(|| f64::from(assoc.ulTxRate) / 1000.0),
            security: auth_label(attrs.wlanSecurityAttributes.dot11AuthAlgorithm).to_string(),
        }))
    }
}

/// SSID -> saved profile name, for networks in range.
unsafe fn profiles(h: HANDLE, guid: &GUID) -> Vec<(String, String)> {
    let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = null_mut();
    if WlanGetAvailableNetworkList(h, guid, 0, null(), &mut list) != ERROR_SUCCESS {
        let _ = WlanMem(list);
        return Vec::new();
    }
    let list = WlanMem(list);
    let count = (*list.0).dwNumberOfItems as usize;
    let items = std::slice::from_raw_parts((*list.0).Network.as_ptr(), count);
    items
        .iter()
        .filter(|n| n.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0)
        .map(|n| (ssid_text(&n.dot11Ssid), from_wide(&n.strProfileName)))
        .collect()
}

pub fn scan(fresh: bool) -> Result<Vec<Bss>, NetError> {
    let h = wlan()?;
    let guid = interface()?;
    unsafe {
        if fresh {
            let before = SCANS.load(Ordering::SeqCst);
            let rc = WlanScan(h, &guid, null(), null(), null());
            if rc == ERROR_SUCCESS {
                // Windows promises a result within 4 seconds.
                let deadline = Instant::now() + Duration::from_secs(6);
                let mut guard = SCAN_SIGNAL.0.lock().unwrap_or_else(|e| e.into_inner());
                while SCANS.load(Ordering::SeqCst) == before {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    guard = SCAN_SIGNAL
                        .1
                        .wait_timeout(guard, left.min(Duration::from_millis(250)))
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
            } else if rc == ERROR_ACCESS_DENIED {
                return Err(NetError::Location);
            }
        }
        let saved = profiles(h, &guid);
        let entries = bss_entries(h, &guid, None)?;
        let mut out = Vec::with_capacity(entries.len());
        for (e, ies) in entries {
            if e.dot11BssType != dot11_BSS_type_infrastructure {
                continue;
            }
            let ssid = ssid_text(&e.dot11Ssid);
            let mhz = e.ulChCenterFrequency / 1000;
            let band = Band::from_mhz(mhz);
            let el = crate::ie::parse(&ies, band == Band::G2);
            let phy = if el.phy != Phy::Unknown {
                el.phy
            } else {
                phy_from(e.dot11BssPhyType)
            };
            out.push(Bss {
                profile: if ssid.is_empty() {
                    None
                } else {
                    saved
                        .iter()
                        .find(|(s, _)| *s == ssid)
                        .map(|(_, p)| p.clone())
                },
                ssid,
                bssid: Mac(e.dot11Bssid),
                rssi: e.lRssi,
                mhz,
                channel: channel_from_mhz(mhz),
                band,
                phy,
                width: el.width,
                streams: el.streams,
                max_mbps: el.max_mbps,
                stations: el.stations,
                busy_pct: el.busy_pct,
                secure: e.usCapabilityInformation & 0x10 != 0,
            });
        }
        if out.is_empty() && !fresh {
            // An empty cache: nothing was ever scanned.
            return Ok(out);
        }
        Ok(out)
    }
}

pub fn can_switch() -> bool {
    true
}

pub fn connect(ssid: &str, profile: &str, bssid: Option<Mac>) -> Result<(), NetError> {
    let h = wlan()?;
    let guid = interface()?;
    if profile.is_empty() {
        return Err(NetError::Failed(
            tr!(
                "This network has no saved profile.",
                "Mạng này chưa được lưu."
            )
            .into(),
        ));
    }
    unsafe {
        let mut dot11: DOT11_SSID = mem::zeroed();
        let bytes = ssid.as_bytes();
        dot11.uSSIDLength = bytes.len().min(32) as u32;
        dot11.ucSSID[..dot11.uSSIDLength as usize]
            .copy_from_slice(&bytes[..dot11.uSSIDLength as usize]);
        let mut list = DOT11_BSSID_LIST {
            Header: NDIS_OBJECT_HEADER {
                Type: 0x80, // NDIS_OBJECT_TYPE_DEFAULT
                Revision: DOT11_BSSID_LIST_REVISION_1 as u8,
                Size: mem::size_of::<DOT11_BSSID_LIST>() as u16,
            },
            uNumOfEntries: 1,
            uTotalNumOfEntries: 1,
            BSSIDs: bssid.map(|b| b.0).unwrap_or_default(),
        };
        let profile_w = wide(profile);
        let params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: profile_w.as_ptr(),
            pDot11Ssid: if ssid.is_empty() {
                null_mut()
            } else {
                &mut dot11
            },
            pDesiredBssidList: if bssid.is_some() {
                &mut list
            } else {
                null_mut()
            },
            dot11BssType: dot11_BSS_type_infrastructure,
            dwFlags: 0,
        };
        let rc = WlanConnect(h, &guid, &params, null());
        if rc != ERROR_SUCCESS {
            return Err(wlan_error(rc));
        }
    }
    Ok(())
}

pub fn open_location_settings() {
    open_url("ms-settings:privacy-location");
}

// ----- IP Helper -------------------------------------------------------------------

unsafe fn sockaddr_ip(sa: *const SOCKADDR) -> Option<IpAddr> {
    if sa.is_null() {
        return None;
    }
    match (*sa).sa_family {
        AF_INET => {
            let v4 = &*(sa as *const SOCKADDR_IN);
            Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(
                v4.sin_addr.S_un.S_addr,
            ))))
        }
        AF_INET6 => {
            let v6 = &*(sa as *const SOCKADDR_IN6);
            Some(IpAddr::V6(Ipv6Addr::from(v6.sin6_addr.u.Byte)))
        }
        _ => None,
    }
}

/// Interface index that carries traffic to the Internet.
fn default_route_index() -> Option<u32> {
    let mut index = 0u32;
    // 1.1.1.1 in network byte order.
    let dest = u32::from_ne_bytes([1, 1, 1, 1]);
    (unsafe { GetBestInterface(dest, &mut index) } == ERROR_SUCCESS).then_some(index)
}

fn kind_of(if_type: u32, description: &str, name: &str) -> Kind {
    let text = format!("{description} {name}");
    match if_type {
        IF_TYPE_IEEE80211 => Kind::Wifi,
        IF_TYPE_WWANPP | 244 => Kind::Cellular,
        IF_TYPE_PPP | IF_TYPE_TUNNEL | IF_TYPE_PROP_VIRTUAL => {
            if super::looks_like_vpn(&text) || if_type == IF_TYPE_PPP {
                Kind::Vpn
            } else {
                Kind::Other
            }
        }
        _ if super::looks_like_vpn(&text) => Kind::Vpn,
        IF_TYPE_ETHERNET_CSMACD => {
            let lower = text.to_lowercase();
            if [
                "hyper-v",
                "virtual",
                "vmware",
                "virtualbox",
                "vethernet",
                "wsl",
                "docker",
                "bluetooth",
            ]
            .iter()
            .any(|v| lower.contains(v))
            {
                Kind::Other
            } else {
                Kind::Ethernet
            }
        }
        _ => Kind::Other,
    }
}

pub fn adapters() -> Vec<Adapter> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    let mut size: u32 = 16 * 1024;
    let mut buffer: Vec<u64> = Vec::new();
    for _ in 0..4 {
        buffer = vec![0u64; (size as usize).div_ceil(8)];
        let rc = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC as u32,
                flags,
                null(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if rc == ERROR_SUCCESS {
            break;
        }
        if rc != 111 {
            // not ERROR_BUFFER_OVERFLOW
            return Vec::new();
        }
    }
    let primary = default_route_index();
    let mut out = Vec::new();
    unsafe {
        let mut p = buffer.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !p.is_null() {
            let a = &*p;
            p = a.Next;
            if a.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
                continue;
            }
            let name = from_pwstr(a.FriendlyName);
            let description = from_pwstr(a.Description);
            let kind = kind_of(a.IfType, &description, &name);
            let up = a.OperStatus == IfOperStatusUp;
            // Teredo, 6to4, ISATAP and similar plumbing.
            if a.IfType == IF_TYPE_TUNNEL && kind == Kind::Other {
                continue;
            }
            let mut ipv4 = Vec::new();
            let mut ipv6 = 0;
            let mut autoconfig = false;
            let mut u = a.FirstUnicastAddress;
            while !u.is_null() {
                match sockaddr_ip((*u).Address.lpSockaddr) {
                    Some(IpAddr::V4(v4)) => {
                        if v4.is_link_local() {
                            autoconfig = true;
                        }
                        ipv4.push(format!("{v4}/{}", (*u).OnLinkPrefixLength));
                    }
                    Some(IpAddr::V6(v6)) if (v6.segments()[0] & 0xffc0) != 0xfe80 => ipv6 += 1,
                    _ => {}
                }
                u = (*u).Next;
            }
            if autoconfig && ipv4.iter().any(|ip| !ip.starts_with("169.254.")) {
                autoconfig = false;
            }
            let mut gateways = Vec::new();
            let mut g = a.FirstGatewayAddress;
            while !g.is_null() {
                if let Some(ip) = sockaddr_ip((*g).Address.lpSockaddr) {
                    gateways.push(ip);
                }
                g = (*g).Next;
            }
            gateways.sort_by_key(|ip| !ip.is_ipv4());
            let mut dns = Vec::new();
            let mut d = a.FirstDnsServerAddress;
            while !d.is_null() {
                if let Some(ip) = sockaddr_ip((*d).Address.lpSockaddr) {
                    // fec0:0:0:ffff::1 and friends are Windows' placeholders.
                    if !matches!(ip, IpAddr::V6(v6) if v6.segments()[0] == 0xfec0) {
                        dns.push(ip);
                    }
                }
                d = (*d).Next;
            }
            let mut row: MIB_IF_ROW2 = mem::zeroed();
            row.InterfaceLuid = a.Luid;
            let (rx, tx) = if GetIfEntry2(&mut row) == ERROR_SUCCESS {
                (row.InOctets, row.OutOctets)
            } else {
                (0, 0)
            };
            let index = a.Anonymous1.Anonymous.IfIndex;
            if !up && !matches!(kind, Kind::Wifi | Kind::Ethernet) {
                continue;
            }
            let link = a.ReceiveLinkSpeed.max(a.TransmitLinkSpeed);
            out.push(Adapter {
                id: index.to_string(),
                name,
                description,
                kind,
                up,
                ipv4,
                ipv6,
                gateways,
                dns,
                link_bps: (up && link > 0 && link != u64::MAX).then_some(link),
                rx_bytes: rx,
                tx_bytes: tx,
                primary: up && primary == Some(index),
                autoconfig,
            });
        }
    }
    out.sort_by_key(|a| {
        (
            !a.primary,
            !a.up,
            a.kind != Kind::Wifi && a.kind != Kind::Ethernet,
        )
    });
    out
}

// ----- ICMP -------------------------------------------------------------------------

pub fn ping(ip: IpAddr, timeout: Duration) -> Option<f64> {
    let IpAddr::V4(v4) = ip else { return None };
    unsafe {
        let h = IcmpCreateFile();
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return None;
        }
        let payload = [0x4eu8; 32];
        let mut reply = [0u8; mem::size_of::<ICMP_ECHO_REPLY>() + 32 + 8 + 64];
        let start = Instant::now();
        let n = IcmpSendEcho(
            h,
            u32::from_ne_bytes(v4.octets()),
            payload.as_ptr().cast(),
            payload.len() as u16,
            null(),
            reply.as_mut_ptr().cast(),
            reply.len() as u32,
            timeout.as_millis().clamp(1, 10_000) as u32,
        );
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        IcmpCloseHandle(h);
        if n == 0 {
            return None;
        }
        let r = std::ptr::read_unaligned(reply.as_ptr() as *const ICMP_ECHO_REPLY);
        if r.Status != 0 {
            return None;
        }
        // RoundTripTime has 1 ms resolution; below that use our own clock.
        Some(if r.RoundTripTime <= 1 {
            elapsed.min(1.0)
        } else {
            f64::from(r.RoundTripTime)
        })
    }
}

// ----- shell and registry ---------------------------------------------------------

pub fn open_url(url: &str) {
    unsafe {
        ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wide(url).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

pub fn autostart() -> bool {
    unsafe {
        let mut key: HKEY = null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            0,
            KEY_READ,
            &mut key,
        ) != ERROR_SUCCESS
        {
            return false;
        }
        let mut size = 0u32;
        let found = RegQueryValueExW(
            key,
            wide("NetPilot").as_ptr(),
            null(),
            null_mut(),
            null_mut(),
            &mut size,
        ) == ERROR_SUCCESS;
        RegCloseKey(key);
        found
    }
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    unsafe {
        let mut key: HKEY = null_mut();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            0,
            null(),
            0,
            KEY_WRITE,
            null(),
            &mut key,
            null_mut(),
        ) != ERROR_SUCCESS
        {
            return Err("registry".into());
        }
        let name = wide("NetPilot");
        let rc = if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let value = wide(format!("\"{}\" --tray", exe.display()));
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr().cast(),
                (value.len() * 2) as u32,
            )
        } else {
            let rc = RegDeleteValueW(key, name.as_ptr());
            if rc == 2 {
                ERROR_SUCCESS
            } else {
                rc
            }
        };
        RegCloseKey(key);
        if rc == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(rc as i32).to_string())
        }
    }
}

// ----- HTTP ------------------------------------------------------------------------

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

struct Request {
    _session: Handle,
    _connection: Handle,
    request: Handle,
}

fn last_error(what: &str) -> String {
    format!("{what} ({})", std::io::Error::last_os_error())
}

fn open_request(url: &str, verb: &str, timeout_ms: i32) -> Result<Request, String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or("only https is supported")?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let path = if path.is_empty() { "/" } else { path };
    let agent = wide(concat!("NetPilot/", env!("CARGO_PKG_VERSION")));
    unsafe {
        let session = Handle(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ));
        if session.0.is_null() {
            return Err(last_error("WinHttpOpen"));
        }
        WinHttpSetTimeouts(
            session.0,
            timeout_ms,
            timeout_ms,
            timeout_ms,
            timeout_ms * 2,
        );
        let connection = Handle(WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0));
        if connection.0.is_null() {
            return Err(last_error("WinHttpConnect"));
        }
        let request = Handle(WinHttpOpenRequest(
            connection.0,
            wide(verb).as_ptr(),
            wide(path).as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return Err(last_error("WinHttpOpenRequest"));
        }
        Ok(Request {
            _session: session,
            _connection: connection,
            request,
        })
    }
}

unsafe fn status(request: *mut c_void) -> u32 {
    let mut status = 0u32;
    let mut size = 4u32;
    WinHttpQueryHeaders(
        request,
        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        null(),
        (&mut status as *mut u32).cast(),
        &mut size,
        null_mut(),
    );
    status
}

fn fetch(
    url: &str,
    timeout_ms: i32,
    sink: &mut dyn FnMut(&[u8]) -> Result<bool, String>,
) -> Result<(), String> {
    let r = open_request(url, "GET", timeout_ms)?;
    unsafe {
        let headers = wide("Accept: application/vnd.github+json, application/octet-stream\r\n");
        WinHttpAddRequestHeaders(
            r.request.0,
            headers.as_ptr(),
            u32::MAX,
            WINHTTP_ADDREQ_FLAG_ADD,
        );
        if WinHttpSendRequest(r.request.0, null(), 0, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(r.request.0, null_mut()) == 0
        {
            return Err(last_error(tr!("No connection", "Không kết nối được")));
        }
        let code = status(r.request.0);
        if code != 200 {
            return Err(format!("HTTP {code}"));
        }
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let mut read = 0u32;
            if WinHttpReadData(
                r.request.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut read,
            ) == 0
            {
                return Err(last_error("WinHttpReadData"));
            }
            if read == 0 || !sink(&buffer[..read as usize])? {
                return Ok(());
            }
        }
    }
}

pub fn http_get(url: &str, max: usize) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    fetch(url, 15_000, &mut |chunk| {
        body.extend_from_slice(chunk);
        if body.len() > max {
            Err("response too large".into())
        } else {
            Ok(true)
        }
    })?;
    Ok(body)
}

/// Download until the body ends or the deadline passes, counting bytes.
pub fn http_download(url: &str, deadline: Instant, counter: &AtomicU64) -> Result<(), String> {
    fetch(url, 8_000, &mut |chunk| {
        counter.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        Ok(Instant::now() < deadline)
    })
}

/// POST zeros until the deadline, counting bytes written.
pub fn http_upload(url: &str, deadline: Instant, counter: &AtomicU64) -> Result<(), String> {
    const TOTAL: u32 = 200 * 1024 * 1024;
    let r = open_request(url, "POST", 8_000)?;
    unsafe {
        let headers = wide("Content-Type: application/octet-stream\r\n");
        if WinHttpSendRequest(r.request.0, headers.as_ptr(), u32::MAX, null(), 0, TOTAL, 0) == 0 {
            return Err(last_error(tr!("No connection", "Không kết nối được")));
        }
        let chunk = vec![0u8; 64 * 1024];
        let mut sent: u32 = 0;
        while sent < TOTAL && Instant::now() < deadline {
            let n = (TOTAL - sent).min(chunk.len() as u32);
            let mut written = 0u32;
            if WinHttpWriteData(r.request.0, chunk.as_ptr().cast(), n, &mut written) == 0 {
                // The server may close early; whatever was written counts.
                break;
            }
            sent += written;
            counter.fetch_add(u64::from(written), Ordering::Relaxed);
        }
        // Dropping the handles aborts the unfinished request.
    }
    Ok(())
}

// ----- updates -----------------------------------------------------------------------

pub fn is_installed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("unins000.exe").is_file()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_adapters() {
        assert_eq!(
            kind_of(IF_TYPE_IEEE80211, "Realtek RTL8822BE", "Wi-Fi"),
            Kind::Wifi
        );
        assert_eq!(
            kind_of(
                IF_TYPE_ETHERNET_CSMACD,
                "Intel(R) Ethernet I219-V",
                "Ethernet"
            ),
            Kind::Ethernet
        );
        assert_eq!(
            kind_of(
                IF_TYPE_ETHERNET_CSMACD,
                "Hyper-V Virtual Ethernet Adapter",
                "vEthernet (WSL)"
            ),
            Kind::Other
        );
        assert_eq!(
            kind_of(IF_TYPE_PROP_VIRTUAL, "WireGuard Tunnel", "wg0"),
            Kind::Vpn
        );
        assert_eq!(
            kind_of(IF_TYPE_ETHERNET_CSMACD, "TAP-Windows Adapter V9", "OpenVPN"),
            Kind::Vpn
        );
    }

    #[test]
    fn reads_adapters_without_crashing() {
        let list = adapters();
        assert!(list.iter().filter(|a| a.primary).count() <= 1);
    }
}

fn update_dir() -> PathBuf {
    std::env::temp_dir().join("NetPilot-update")
}

/// Download the release asset, check it against GitHub's SHA-256 digest and
/// start it. The installer closes NetPilot and starts the new version; the
/// portable build swaps its own executable and relaunches.
pub fn install_update(update: &crate::updates::Update) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::io::Write;

    let url = update
        .download
        .as_deref()
        .ok_or("No download for this platform")?;
    let expected = update
        .sha256
        .as_deref()
        .ok_or("GitHub published no checksum")?;
    let dir = update_dir();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(crate::updates::asset_name());
    let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut written = 0u64;
    let mut failure = None;
    fetch(url, 30_000, &mut |chunk| {
        hasher.update(chunk);
        written += chunk.len() as u64;
        if written > 256 * 1024 * 1024 {
            return Err("download too large".into());
        }
        if let Err(e) = file.write_all(chunk) {
            failure = Some(e.to_string());
            return Ok(false);
        }
        Ok(true)
    })?;
    if let Some(e) = failure {
        return Err(e);
    }
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != expected {
        let _ = std::fs::remove_file(&path);
        return Err("The download does not match GitHub's checksum.".into());
    }
    if is_installed() {
        let file = wide(&path);
        let params = wide("/SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS");
        let mut info: windows_sys::Win32::UI::Shell::SHELLEXECUTEINFOW =
            unsafe { std::mem::zeroed() };
        info.cbSize =
            std::mem::size_of::<windows_sys::Win32::UI::Shell::SHELLEXECUTEINFOW>() as u32;
        info.fMask = windows_sys::Win32::UI::Shell::SEE_MASK_NOASYNC;
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        if unsafe { windows_sys::Win32::UI::Shell::ShellExecuteExW(&mut info) } == 0 {
            return Err("Could not start the installer".into());
        }
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let old = exe.with_extension("old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old).map_err(|e| e.to_string())?;
    if let Err(error) = std::fs::copy(&path, &exe) {
        let _ = std::fs::rename(&old, &exe);
        return Err(error.to_string());
    }
    std::process::Command::new(&exe)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn cleanup_after_update() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_extension("old"));
    }
    let _ = std::fs::remove_dir_all(update_dir());
}
