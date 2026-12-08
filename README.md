<p align="center">
  <img src="packaging/icons/netpilot.png" width="104" height="104" alt="NetPilot icon">
</p>

<h1 align="center">NetPilot</h1>

<p align="center">
  Find out why your connection is slow, and get on the fastest Wi-Fi access point.<br>
  A native network monitor for Windows and macOS. One ~1 MB binary, about 5 MB of RAM, no WebView.
</p>

<p align="center">
  <a href="https://github.com/tuancris/netpilot/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/tuancris/netpilot?color=4f8dff"></a>
  <a href="https://github.com/tuancris/netpilot/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/tuancris/netpilot/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-22d3ee"></a>
  <img alt="Windows and macOS" src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS-8089a0">
</p>

<p align="center">
  <a href="https://github.com/tuancris/netpilot/releases/latest"><b>Download</b></a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#how-auto-picks-the-fastest-wi-fi">How Auto works</a> ·
  <a href="#how-find-fastest-works">How “Find fastest” works</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

<p align="center"><img src="docs/screenshots/1-overview.png" alt="NetPilot overview: quality score, latency, jitter, DNS, packet loss and a live quality chart" width="860"></p>

## Why NetPilot

Office and home networks often have several access points with the same name. Windows usually stays on the one it joined first, even when you have moved next to a better one, and a slow page could be weak signal, a crowded 2.4 GHz channel, the router, DNS or your provider. NetPilot measures each layer and tells you which one is the problem.

- **One quality score.** Signal, latency, jitter, packet loss and throughput become a 0–100 score that updates every few seconds.
- **Every layer measured.** Router latency, Internet latency, jitter, DNS lookup time and packet loss are shown side by side, so you can see whether the slowdown is your Wi-Fi or the Internet.
- **Always on the fastest Wi-Fi.** In **Auto** mode NetPilot keeps you on the best access point of your network, and on the best of your saved networks when several are in range. Every switch is measured and undone if it is not faster.
- **The fastest access point, measured.** NetPilot ranks every access point in range by predicted speed. On Windows, **Find fastest** joins each saved candidate, measures real download speed and keeps the winner. If something goes wrong it puts you back where you started.
- **Plain-language diagnostics.** Findings such as “the 2.4 GHz channel is busy” or “DNS is slow, the network is fine”, each with evidence, a confidence level and what to do about it.
- **Native and light.** Win32 on Windows and AppKit on macOS, written in Rust. The whole window is drawn by NetPilot, so it uses about 5 MB of private memory and stays out of the way in the tray.
- **English and Vietnamese.** Pick the language in Settings, or let NetPilot follow Windows or macOS.
- **Private.** No account, no telemetry and no NetPilot server. Settings and history stay on your computer.

## Screenshots

| Wi-Fi: access points ranked by predicted speed | Diagnostics in plain words |
| --- | --- |
| <img src="docs/screenshots/2-wifi.png" alt="Wi-Fi page with Find fastest results and nearby access points"> | <img src="docs/screenshots/4-diagnostics.png" alt="Diagnostics page"> |
| **History: speed tests and every change** | **Settings** |
| <img src="docs/screenshots/5-history.png" alt="History page"> | <img src="docs/screenshots/6-settings.png" alt="Settings page"> |

Screenshots use sample data (`NETPILOT_DEMO=1`), not a real network.

## Download

| Platform | File |
| --- | --- |
| Windows 10/11 x64, installer (recommended) | [netpilot-windows-x64-setup.exe](https://github.com/tuancris/netpilot/releases/latest/download/netpilot-windows-x64-setup.exe) |
| Windows 10/11 x64, portable | [netpilot-windows-x64.exe](https://github.com/tuancris/netpilot/releases/latest/download/netpilot-windows-x64.exe) |
| macOS 11+, Apple silicon and Intel | [netpilot-macos-universal.dmg](https://github.com/tuancris/netpilot/releases/latest/download/netpilot-macos-universal.dmg) |
| Checksums | [SHA256SUMS.txt](https://github.com/tuancris/netpilot/releases/latest/download/SHA256SUMS.txt) |

**Windows.** The installer is per-user and needs no administrator rights. The executables are not code-signed yet, so SmartScreen may warn on first launch: choose **More info → Run anyway**.

**macOS.** Open the DMG and drag NetPilot into Applications. The app is ad-hoc signed and not notarized, so right-click it and choose **Open** the first time, or allow it under **System Settings → Privacy & Security**.

**Updates.** NetPilot checks GitHub Releases at launch and every six hours. When a new version is out, a notification appears and the sidebar shows **Update to x.y.z**. On Windows, **Settings → Install** downloads the new version, checks its SHA-256 digest against the one GitHub publishes, installs it and restarts NetPilot. On macOS, the release page opens so you can replace the app.

## Quick start

1. **Overview** shows the quality score and each measurement. A green dot is good, amber is borderline, red is a problem.
2. **Wi-Fi → Scan** lists every access point in range with band, signal, channel and predicted speed. If Windows hides Wi-Fi details, select **Open Location settings** and allow location access for desktop apps. Windows requires this before any app can read Wi-Fi names.
3. **Wi-Fi → Find fastest** (Windows) tests your saved access points one by one and keeps the fastest. Your connection drops for a few seconds per access point, so run it when you are not on a call.
4. **Wi-Fi → Connect** on a row switches to that access point straight away.
5. **Overview → Run speed test** measures download, upload and ping on your current connection without changing anything.
6. **Diagnostics** explains what is slowing you down once NetPilot has about a minute of measurements.
7. **Settings** chooses how much NetPilot may do on its own:

| Mode | What NetPilot does |
| --- | --- |
| **Watch** | Only measures. It never suggests or changes access points. |
| **Suggest** (default) | Notifies you when a clearly faster access point is in range. You decide whether to switch. |
| **Auto** | Keeps you on the fastest access point and saved network in range. It checks every switch and switches back if it is not faster. It waits while a call or upload is running, or while a full-tunnel VPN carries your traffic. |

Closing the window keeps NetPilot in the notification area. Right-click the tray icon to quit. Keyboard: **Ctrl+1…6** or **Ctrl+Tab** switch pages.

## How Auto picks the fastest Wi-Fi

1. NetPilot measures your connection every few seconds (every 5 seconds when the window is hidden) and scans nearby Wi-Fi once a minute, every 15 seconds when the connection is poor.
2. It ranks every access point it can join: other access points of your current network, and your other saved networks when **Switch between saved networks** is on (the default).
3. It moves when the connection has scored below 55 for 15 seconds and another access point is predicted at least 15 points better, or when the connection is fine but another one is at least 25 points better. A saved network NetPilot has never measured needs 10 points more, because a strong signal says nothing about its Internet line.
4. After a switch it measures for 15 seconds. If the new access point is not better, NetPilot returns to the previous one and avoids the new one for 10 minutes. Switches are at least two minutes apart.
5. Networks that look like a phone hotspot (“iPhone”, “Galaxy”, “AndroidAP”…) are never chosen automatically, because they use mobile data. You can still join them from the Wi-Fi list.

**VPNs.** Only a VPN that carries your Internet traffic (holds the default route) pauses switching. Mesh networks such as Tailscale and ZeroTier, and split-tunnel VPNs, keep working across a switch and do not pause it.

## How “Find fastest” works

1. NetPilot scans and ranks access points from signal, band, channel width, Wi-Fi generation, channel load and how each one performed for you before. This ranking is a prediction.
2. **Find fastest** joins each eligible access point in turn: the best access points of your network plus the best one of each other saved network (unless you turn off **Switch between saved networks**). Phone hotspots are skipped.
3. For each one it confirms that Windows really joined that access point (by BSSID) and that the Wi-Fi adapter carries the default route, then measures download speed and latency.
4. It keeps the fastest. Close results are decided by latency. If the test is cancelled or an access point cannot be verified, NetPilot returns you to the original one and says so.

Each trial briefly interrupts the connection and transfers data. Results depend on the Wi-Fi driver and conditions at the time. NetPilot never changes DNS, IP settings, MAC addresses or routes. On macOS the system decides which access point to join, so NetPilot ranks and monitors only.

| Feature | Windows | macOS |
| --- | --- | --- |
| Quality score, latency, jitter, DNS, loss, live traffic | ✓ | ✓ |
| Diagnostics and local history | ✓ | ✓ |
| Access point scan and predicted ranking | ✓ | ✓ (CoreWLAN data) |
| On-demand speed test | ✓ | ✓ |
| Switch to an access point, verified | ✓ | — |
| Find fastest (measured comparison) | ✓ | — |
| Automatic switching between access points and saved networks | ✓ | — |
| Tray / menu-bar mode, release notifications | ✓ | ✓ |
| One-click update | ✓ | Opens the release page |

## Data and network activity

- Settings and up to 600 measurement points live in `%LOCALAPPDATA%\NetPilot` on Windows and `~/Library/Application Support/NetPilot` on macOS. NetPilot collects no telemetry and never reads Wi-Fi passwords.
- Routine checks are small: a ping to your router, TCP handshakes with `1.1.1.1:443` and `8.8.8.8:443`, and an occasional DNS lookup through the system resolver.
- Speed tests and Find fastest use Cloudflare’s speed test endpoints and can transfer hundreds of megabytes. They only run when you ask.
- Update checks call the GitHub Releases API.
- Windows only shows Wi-Fi names and access point addresses to apps that have location access. See [Microsoft: Wi-Fi access and location](https://learn.microsoft.com/windows/win32/nativewifi/wi-fi-access-location-changes) and [Apple CoreWLAN](https://developer.apple.com/documentation/corewlan).

## Footprint

On a Windows 11 Pro test machine, the x64 release build used about **5 MB of private memory** and about **23 MB of working set** with the window open on Overview. Hidden in the tray it probes less often. The portable executable is under 1 MB. Figures vary with the system and go up briefly during a speed test.

## Build from source

Use stable Rust (1.85+). On Windows install the MSVC toolchain and Windows SDK; on macOS install the Xcode Command Line Tools.

```sh
cargo build --release --locked
cargo test --locked
cargo clippy --locked --all-targets
```

The release binary also works from a terminal: `netpilot version`, `netpilot status`, `netpilot scan`.

Run with sample data, or save every page as an image:

```powershell
$env:NETPILOT_DEMO = 1; .\target\release\netpilot.exe
$env:NETPILOT_DATA_DIR = "$env:TEMP\np"; $env:NETPILOT_CAPTURE = "$env:TEMP\shots"; .\target\release\netpilot.exe --smoke
```

| Path | Contents |
| --- | --- |
| `src/engine.rs`, `probe.rs`, `score.rs` | Measurement loop and quality score |
| `src/pilot.rs`, `diagnose.rs` | Switching policy, Find fastest, diagnostics |
| `src/sys/` | OS integration: Native Wi-Fi, IP Helper, WinHTTP on Windows; CoreWLAN on macOS |
| `src/ui/win32.rs` | Windows interface, drawn with GDI+ and GDI into one back buffer |
| `src/ui/macos.rs` | macOS interface (AppKit) |
| `src/ui/view.rs` | Shared view model and actions |

Pushing a tag `vX.Y.Z` that matches `Cargo.toml` and `CHANGELOG.md` makes GitHub Actions build the Windows installer, the portable executable and a universal macOS DMG, then publish them with SHA-256 checksums.

## Contributing

Bug reports and pull requests are welcome. For Wi-Fi problems, include the Windows or macOS version, the Wi-Fi adapter model, what you did and what happened. Remove network names, IP addresses and access point addresses before posting. [Open an issue](https://github.com/tuancris/netpilot/issues/new)

Released under the [MIT License](LICENSE).
