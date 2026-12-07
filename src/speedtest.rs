//! On-demand speed test against Cloudflare's public speed endpoints
//! (`speed.cloudflare.com`, the same servers behind speed.cloudflare.com).
//! Runs only when asked: it moves tens of megabytes.
//!
//! Several parallel streams fill the link the way a browser does; the first
//! second is discarded so TCP slow start does not drag the result down.

use std::{
    net::{SocketAddr, ToSocketAddrs},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

const HOST: &str = "speed.cloudflare.com";
const DOWN: &str = "https://speed.cloudflare.com/__down?bytes=250000000";
const UP: &str = "https://speed.cloudflare.com/__up";
const STREAMS: usize = 4;
const WARMUP: Duration = Duration::from_millis(1000);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Result {
    pub ping_ms: Option<f64>,
    pub down_mbps: Option<f64>,
    pub up_mbps: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stage {
    Ping,
    Download(f64),
    Upload(f64),
}

/// Median of a few TCP handshakes to the test server.
pub fn ping() -> Option<f64> {
    let addr: SocketAddr = (HOST, 443).to_socket_addrs().ok()?.find(|a| a.is_ipv4())?;
    let mut values: Vec<f64> = (0..5)
        .filter_map(|_| crate::probe::tcp_rtt(addr, Duration::from_secs(2)))
        .collect();
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    Some(values[values.len() / 2])
}

/// Run `STREAMS` transfers for `seconds` and return Mbit/s after warm-up.
fn transfer(
    upload: bool,
    seconds: u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> Option<f64> {
    let counter = Arc::new(AtomicU64::new(0));
    let start = Instant::now();
    let deadline = start + Duration::from_secs(seconds);
    let errors = Arc::new(AtomicU64::new(0));
    let handles: Vec<_> = (0..STREAMS)
        .map(|_| {
            let counter = counter.clone();
            let errors = errors.clone();
            std::thread::spawn(move || {
                let r = if upload {
                    crate::sys::http_upload(UP, deadline, &counter)
                } else {
                    crate::sys::http_download(DOWN, deadline, &counter)
                };
                if r.is_err() {
                    errors.fetch_add(1, Ordering::Relaxed);
                }
            })
        })
        .collect();
    let mut warm: Option<(Instant, u64)> = None;
    let mut rate = None;
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(200));
        let now = Instant::now();
        let bytes = counter.load(Ordering::Relaxed);
        match warm {
            None if now - start >= WARMUP => warm = Some((now, bytes)),
            Some((t0, b0)) => {
                let secs = (now - t0).as_secs_f64();
                if secs > 0.2 {
                    let mbps = (bytes - b0) as f64 * 8.0 / secs / 1e6;
                    if mbps > 0.0 {
                        rate = Some(mbps);
                        progress(mbps);
                    }
                }
            }
            None => {}
        }
        if errors.load(Ordering::Relaxed) == STREAMS as u64 {
            break;
        }
    }
    // Finish all transfers before another AP can be selected. Socket timeouts
    // bound the wait if an in-flight request stalls.
    for handle in handles {
        let _ = handle.join();
    }
    if cancel.load(Ordering::Relaxed)
        || counter.load(Ordering::Relaxed) == 0
        || errors.load(Ordering::Relaxed) == STREAMS as u64
    {
        return None;
    }
    rate.or_else(|| {
        let secs = start
            .elapsed()
            .min(Duration::from_secs(seconds))
            .as_secs_f64()
            .max(0.1);
        Some(counter.load(Ordering::Relaxed) as f64 * 8.0 / secs / 1e6)
    })
}

pub fn download(seconds: u64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Option<f64> {
    transfer(false, seconds, cancel, progress)
}

pub fn upload(seconds: u64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Option<f64> {
    transfer(true, seconds, cancel, progress)
}

pub fn run(cancel: &AtomicBool, report: &mut dyn FnMut(Stage)) -> Result {
    report(Stage::Ping);
    let ping_ms = ping();
    let mut result = Result {
        ping_ms,
        ..Result::default()
    };
    if cancel.load(Ordering::Relaxed) {
        return result;
    }
    result.down_mbps = download(8, cancel, &mut |m| report(Stage::Download(m)));
    if cancel.load(Ordering::Relaxed) {
        return result;
    }
    result.up_mbps = upload(6, cancel, &mut |m| report(Stage::Upload(m)));
    result
}
