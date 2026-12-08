#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(not(any(windows, target_os = "macos")))]
compile_error!("NetPilot supports Windows and macOS.");

mod diagnose;
mod engine;
mod i18n;
mod ie;
mod model;
mod pilot;
mod probe;
mod score;
mod settings;
mod speedtest;
mod store;
mod sys;
mod ui;
mod updates;
mod util;

fn main() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        if std::env::args_os().len() > 1 {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }

    if std::env::args().nth(1).is_none() || std::env::args().nth(1).as_deref() == Some("--tray") {
        sys::cleanup_after_update();
    }

    let result = match std::env::args().nth(1).as_deref() {
        None => ui::run(false, false),
        Some("--tray") => ui::run(true, false),
        Some("--smoke") if std::env::var_os("NETPILOT_DATA_DIR").is_some() => ui::run(false, true),
        Some("version" | "--version" | "-V") => {
            println!("NetPilot v{}", updates::CURRENT);
            Ok(())
        }
        Some("status" | "scan") => {
            for adapter in sys::adapters() {
                println!(
                    "{} · {} · {} · {:?}",
                    adapter.name,
                    adapter.kind.label(),
                    if adapter.primary {
                        "default route"
                    } else {
                        "secondary"
                    },
                    adapter.ipv4
                );
            }
            match sys::wifi_link() {
                Ok(Some(link)) => println!(
                    "Wi-Fi: {} · {} · {:?}",
                    link.ssid,
                    link.bssid.masked(),
                    link.rssi
                ),
                Ok(None) => println!("Wi-Fi is disconnected."),
                Err(e) => println!("Wi-Fi: {e}"),
            }
            if std::env::args().nth(1).as_deref() == Some("scan") {
                sys::scan(true)
                    .map(|list| {
                        for ap in list {
                            println!("{} · {}", engine::describe(&ap), ap.bssid.masked());
                        }
                    })
                    .map_err(|e| e.to_string())
            } else {
                Ok(())
            }
        }
        Some(_) => Err("Usage: netpilot [version | status | scan | --tray]".into()),
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
