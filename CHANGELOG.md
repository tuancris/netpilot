# Changelog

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
