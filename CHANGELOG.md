# Changelog

## 0.3.0

- Auto mode now keeps you on the fastest Wi-Fi without approving a network first. It moves between access points of the same network and, by default, between your saved networks. A network NetPilot has never measured must be predicted 10 points better, and every switch is still verified and rolled back if it is not faster.
- Connect from the Wi-Fi list switches right away, with no confirmation and no 15-second check. NetPilot keeps the access point you chose for 30 minutes and only steps in again if the connection becomes poor. A hand-picked switch is never rolled back, and the access point is not put on the avoid list if it fails.
- Access points paused after a failed automatic switch, and saved networks outside the current one, can still be joined by hand.
- Networks that look like a phone hotspot are never chosen automatically. They can still be joined from the Wi-Fi list.
- Fix: Tailscale, ZeroTier and split-tunnel VPNs no longer pause switching or show “VPN is active”. Only a VPN that carries the Internet traffic does.
- Vietnamese interface. Settings → Language switches between System, English and Tiếng Việt without restarting.
- Lighter in the tray: when the window is hidden NetPilot frees its drawing buffer, refreshes less often and returns unused memory to Windows.
- Fix: the Diagnostics page no longer shows an empty tip under findings that have no advice.

## 0.2.0

- New Windows interface. Dark theme with a sidebar, quality score ring, metric cards, a live quality chart, an access point table with signal bars and predicted-speed bars, toggles, and in-app confirmation dialogs. Everything is drawn by NetPilot with anti-aliased GDI+, in a single window.
- New app icon.
- One-click updates on Windows: NetPilot downloads the new release, checks its SHA-256 digest against GitHub and installs it. Portable copies replace themselves.
- Settings now cover Watch, Suggest and Auto modes, VPN and call pauses, notifications, and starting with Windows, each with an explanation.
- Connect to any saved access point straight from the Wi-Fi list.
- Smooth scrolling, keyboard shortcuts (Ctrl+1…6, Ctrl+Tab) and per-monitor DPI scaling.
- `NETPILOT_DEMO=1` shows sample data for screenshots.

## 0.1.0

- Native Windows and macOS network dashboards with latency, jitter, probe loss, live traffic, diagnostics, and local history.
- Nearby Wi-Fi scanning and predicted access-point ranking, with read-only Wi-Fi analysis on macOS.
- Windows timed download comparisons for eligible saved access points, verified associations, and best-effort recovery.
- On-demand Internet speed tests, tray or menu-bar mode, and GitHub release notifications.
- Windows x64 installer and portable executable, plus a universal macOS disk image.
