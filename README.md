<p align="center">
  <img src="packaging/icons/netpilot.png" width="96" height="96" alt="NetPilot icon">
</p>

<h1 align="center">NetPilot</h1>

<p align="center">A native Wi-Fi and network monitor for Windows and macOS.</p>

<p align="center">
  <a href="https://github.com/tuancris/netpilot/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/tuancris/netpilot"></a>
  <a href="https://github.com/tuancris/netpilot/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/tuancris/netpilot/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-blue"></a>
</p>

NetPilot helps you work out whether a slow connection comes from weak Wi-Fi, a busy channel, your gateway, DNS, or the Internet path. It shows live network quality, ranks nearby access points, and can run an on-demand speed test. On Windows, it can also test and switch among eligible saved access points.

Built in Rust with Win32 on Windows and AppKit on macOS. NetPilot runs as a regular user, uses native controls, and needs no account or NetPilot server.

## Download

| Platform | Package |
| --- | --- |
| Windows 10/11 x64 | [Per-user installer](https://github.com/tuancris/netpilot/releases/latest/download/netpilot-windows-x64-setup.exe) · [Portable EXE](https://github.com/tuancris/netpilot/releases/latest/download/netpilot-windows-x64.exe) |
| macOS 11+ (Apple silicon and Intel) | [Universal DMG](https://github.com/tuancris/netpilot/releases/latest/download/netpilot-macos-universal.dmg) |
| Verify the download | [SHA-256 checksums](https://github.com/tuancris/netpilot/releases/latest/download/SHA256SUMS.txt) |

On macOS, drag NetPilot into Applications. The first Windows and macOS releases are unsigned by a trusted developer identity. Windows may show a SmartScreen warning. macOS may require approval under **System Settings → Privacy & Security**. NetPilot checks GitHub for new releases and shows the release link in **Settings**.

## Quick start

1. Open **Overview** to see connection quality, gateway and Internet latency, jitter, probe loss, and live traffic.
2. Open **Wi-Fi** and select **Scan** to compare nearby access points. If the operating system hides Wi-Fi details, use **Location settings** to grant access.
3. On Windows, connect to your saved Wi-Fi and make sure Wi-Fi carries the default route. Select **Wi-Fi → Find fastest** and confirm to test eligible access points. To include other saved Wi-Fi names, enable **Settings → Allow other Wi-Fi**.
4. Use **Overview → Run speed test** to measure download and upload performance on the active Internet route without changing Wi-Fi.

| Feature | Windows | macOS |
| --- | --- | --- |
| Network monitoring, diagnostics, and local history | Yes | Yes |
| Nearby access-point scans and predicted ranking | Yes | Yes, with available CoreWLAN data |
| On-demand Internet speed test | Yes | Yes |
| Switch to a saved access point and verify the change | Yes, subject to adapter and driver support | Managed by macOS |
| Compare saved access points by measured download speed | Yes | — |
| Optional automatic roaming on an approved saved profile | Yes | — |
| Tray/menu-bar mode and release notifications | Yes | Yes |

## What “fastest” means

The scan ranks access points using available evidence such as signal, band, channel width, channel load, and local history. The scan score is a prediction. The Windows **Find fastest** test checks the actual access-point address and Wi-Fi route before accepting measurements. It compares download speed and uses latency to break close results. If the test is canceled or the selected access point cannot be verified, NetPilot attempts to restore the original connection and reports the outcome.

Windows starts in **Suggest** mode. **Auto** is opt-in for a saved profile, and NetPilot uses VPN and sustained-upload checks to avoid switching during some active sessions. A timed trial briefly changes the connection and can use substantial data. Results depend on the driver, Internet path, and conditions at the time of testing. NetPilot leaves DNS, IP addressing, MAC addresses, and routing policy to the operating system.

## Data and network activity

- No telemetry or Wi-Fi passwords are collected by NetPilot. Settings and bounded history stay under `%LOCALAPPDATA%\NetPilot` on Windows and `~/Library/Application Support/NetPilot` on macOS.
- Routine checks use small TCP, DNS, and gateway probes. The default TCP targets are `1.1.1.1:443` and `8.8.8.8:443`. The DNS probe uses the system resolver.
- On-demand bandwidth tests use Cloudflare’s speed test endpoints. Release checks use GitHub.
- Location permission lets the operating system disclose Wi-Fi identifiers to NetPilot. On recent Windows builds, the relevant setting is **Settings → Privacy & security → Location**. [Microsoft Wi-Fi permissions](https://learn.microsoft.com/windows/win32/nativewifi/wi-fi-access-location-changes) · [Apple CoreWLAN](https://developer.apple.com/documentation/corewlan)

## Windows footprint

On one Windows 11 Pro test machine (build 26300), the x64 release build used **3.70–3.83 MiB of private memory** and **20.75–20.86 MiB of working set** with the dashboard open in Watch mode. Figures cover ten one-second samples with the app idle and no speed test. The local portable executable was **649 KiB**. Resource use can vary across systems and while testing a connection.

## Build and test

Use stable Rust and the native build tools for the host OS. For Windows, install the MSVC toolchain and Windows SDK. For macOS, install Xcode Command Line Tools.

```sh
cargo build --locked --release
cargo test --locked
cargo clippy --locked --all-targets
```

From a terminal, run `netpilot version`, `netpilot status`, or `netpilot scan`. On macOS, the release binary is also available at `/Applications/NetPilot.app/Contents/MacOS/netpilot`.

The shared Rust code under `src/` contains the probe loop, scoring, diagnostics, switching policy, and local JSON storage. `src/sys/` contains OS integrations. `src/ui/` contains the native frontends and their shared view model. GitHub Actions verifies tagged versions and packages the Windows installer, portable executable, and universal macOS DMG with SHA-256 checksums.

## Contributing

Bug reports are welcome. Include the OS version, adapter model, the feature you were using, and the observed behavior. Remove private network names, IP addresses, and access-point addresses from reports. [Open an issue](https://github.com/tuancris/netpilot/issues/new)

Released under the [MIT License](LICENSE).
