//! Lightweight probes. One round of probes sends a handful of packets:
//!
//! * gateway: one ICMP echo to the router (platform backend);
//! * Internet: one TCP handshake to each target (SYN, SYN-ACK, then close),
//!   which works on networks that block ping and carries no payload;
//! * DNS: one lookup of a random name through the system resolver, so the
//!   answer cannot come from a cache.

use std::{
    collections::VecDeque,
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    time::{Duration, Instant},
};

/// Time a TCP handshake. `None` means it failed or timed out.
pub fn tcp_rtt(addr: SocketAddr, timeout: Duration) -> Option<f64> {
    let start = Instant::now();
    let stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    drop(stream);
    Some(ms)
}

/// Best of the targets that answered; `None` when all failed.
pub fn internet_rtt(targets: &[SocketAddr], timeout: Duration) -> Option<f64> {
    let results: Vec<Option<f64>> = if targets.len() > 1 {
        std::thread::scope(|scope| {
            let handles: Vec<_> = targets
                .iter()
                .map(|&t| scope.spawn(move || tcp_rtt(t, timeout)))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().ok().flatten())
                .collect()
        })
    } else {
        targets.iter().map(|&t| tcp_rtt(t, timeout)).collect()
    };
    results.into_iter().flatten().reduce(f64::min)
}

/// Time a lookup of a random name. NXDOMAIN is an answer too; what we
/// measure is how long the resolver chain takes to give one.
pub fn dns_ms(seed: u64) -> Option<f64> {
    let name = format!("np-{seed:x}.example.com:443");
    let start = Instant::now();
    match name.to_socket_addrs() {
        Ok(_) => Some(start.elapsed().as_secs_f64() * 1000.0),
        Err(e) => {
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            // "No such host" is a successful round trip; a resolver that is
            // down usually fails only after several seconds.
            (e.kind() != std::io::ErrorKind::TimedOut && ms < 8000.0).then_some(ms)
        }
    }
}

pub fn parse_targets(list: &[String]) -> Vec<SocketAddr> {
    list.iter()
        .filter_map(|t| {
            let t = t.trim();
            t.parse::<SocketAddr>()
                .ok()
                .or_else(|| format!("{t}:443").parse().ok())
        })
        .collect()
}

/// Rolling window of probe results for loss, jitter and averages.
#[derive(Clone, Debug, Default)]
pub struct Window {
    samples: VecDeque<Option<f64>>,
    cap: usize,
}

impl Window {
    pub fn new(cap: usize) -> Window {
        Window {
            samples: VecDeque::with_capacity(cap),
            cap,
        }
    }

    pub fn push(&mut self, value: Option<f64>) {
        if self.samples.len() == self.cap {
            self.samples.pop_front();
        }
        self.samples.push_back(value);
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn last(&self) -> Option<f64> {
        self.samples.back().copied().flatten()
    }

    /// Percentage of probes that failed. Needs a few samples to mean anything.
    pub fn loss_pct(&self) -> Option<f64> {
        if self.samples.len() < 3 {
            return None;
        }
        let lost = self.samples.iter().filter(|s| s.is_none()).count();
        Some(lost as f64 * 100.0 / self.samples.len() as f64)
    }

    /// Median of the recent successful probes: robust to one slow outlier.
    pub fn median(&self, recent: usize) -> Option<f64> {
        let mut values: Vec<f64> = self
            .samples
            .iter()
            .rev()
            .take(recent)
            .flatten()
            .copied()
            .collect();
        if values.is_empty() {
            return None;
        }
        values.sort_by(f64::total_cmp);
        let middle = values.len() / 2;
        Some(if values.len() % 2 == 0 {
            (values[middle - 1] + values[middle]) / 2.0
        } else {
            values[middle]
        })
    }

    /// Mean absolute difference between consecutive successful probes (RFC 3550 style).
    pub fn jitter(&self) -> Option<f64> {
        let values: Vec<f64> = self.samples.iter().flatten().copied().collect();
        if values.len() < 3 {
            return None;
        }
        let diffs: f64 = values.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
        Some(diffs / (values.len() - 1) as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn window_stats() {
        let mut w = Window::new(5);
        assert_eq!(w.loss_pct(), None);
        for v in [
            Some(10.0),
            Some(20.0),
            None,
            Some(10.0),
            Some(30.0),
            Some(10.0),
        ] {
            w.push(v);
        }
        assert_eq!(w.len(), 5);
        assert_eq!(w.loss_pct(), Some(20.0));
        assert_eq!(w.median(10), Some(15.0));
        assert_eq!(w.last(), Some(10.0));
        // 20->10->30->10: 10 + 20 + 20 over 3
        assert!((w.jitter().unwrap() - 50.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn tcp_probe_against_local_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let rtt = internet_rtt(&[addr], Duration::from_secs(1));
        assert!(rtt.is_some_and(|ms| ms < 500.0));
        drop(listener);
        assert!(tcp_rtt(addr, Duration::from_millis(300)).is_none());
    }

    #[test]
    fn targets_parse() {
        let t = parse_targets(&["1.1.1.1".into(), "8.8.8.8:53".into(), "nonsense".into()]);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].port(), 443);
        assert_eq!(t[1].port(), 53);
    }
}
