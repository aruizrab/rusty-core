//! How much may be on its way to one address (RFC 9260 §7.2).

use core::net::IpAddr;
use core::time::Duration;

use rusty_core_node::Time;
use serde::{Deserialize, Serialize};

use crate::config::Config;

/// The congestion window of a path. All octets are those of whole chunks with padding.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Window {
    /// How many octets may be on their way (cwnd).
    size: usize,
    /// Above this size it grows slowly (ssthresh).
    threshold: usize,
    /// Octets that arrived since it last grew slowly (`partial_bytes_acked`).
    toward_growth: usize,
    in_flight: usize,
    /// Only one packet may be on its way, because the last ones got lost.
    single: bool,
    /// The next packet may exceed the window (RFC 9260 §7.2.4, step 3).
    may_exceed: bool,
    /// Whether the peer has said since the last timeout that it has no room for what is on its
    /// way, which then only tests that (a zero window probe). If it is not acknowledged in time,
    /// neither the peer nor the path has failed (RFC 9260 §6.1, rule A).
    pub(super) refused: bool,
    /// When new data was last sent.
    last_used: Time,
}

impl Window {
    pub(super) fn new(address: IpAddr, config: &Config, now: Time) -> Self {
        let chunks = config.max_chunks();
        let limit = if address.is_ipv4() { 4404 } else { 4344 };
        Self {
            // RFC 9260 §7.2.1.
            size: (4 * chunks).min(limit.max(2 * chunks)),
            threshold: usize::MAX,
            toward_growth: 0,
            in_flight: 0,
            single: false,
            may_exceed: false,
            refused: false,
            last_used: now,
        }
    }

    /// Octets on their way.
    pub(super) fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// Whether another packet may go out. Its end can exceed the window (RFC 9260 §6.1,
    /// rule B).
    pub(super) fn has_room(&self) -> bool {
        let limit = if self.single { 1 } else { self.size };
        self.in_flight < limit
    }

    /// Whether a packet with lost chunks may go out.
    pub(super) fn has_room_for_lost(&self) -> bool {
        self.may_exceed || self.has_room()
    }

    /// Notes that a chunk was sent, or that the peer threw one away that it had.
    pub(super) fn add(&mut self, octets: usize) {
        self.in_flight += octets;
    }

    /// Notes that a chunk is no longer on its way, because it arrived or got lost.
    pub(super) fn remove(&mut self, octets: usize) {
        self.in_flight -= octets;
    }

    /// Notes that a packet was sent.
    pub(super) fn end_packet(&mut self) {
        self.may_exceed = false;
    }

    /// Notes that new data is about to be sent. After a pause, the window is smaller
    /// (RFC 9260 §7.2.1).
    pub(super) fn wake(&mut self, timeout: Duration, config: &Config, now: Time) {
        let pause = now.since(self.last_used);
        let floor = 4 * config.max_chunks();
        if self.in_flight == 0 && pause >= timeout && self.size > floor {
            self.threshold = self.size;
            // Halving 32 times reaches the floor from any size.
            for _ in 0..(pause.as_nanos() / timeout.as_nanos()).min(32) {
                self.size = (self.size / 2).max(floor);
            }
        }
        self.last_used = now;
    }

    /// Octets arrived. `before` is how many were on their way until then.
    pub(super) fn grow(&mut self, arrived: usize, before: usize, config: &Config) {
        let step = config.max_chunks();
        let was_full = before >= self.size;
        if self.size <= self.threshold {
            // RFC 9260 §7.2.1.
            if was_full {
                self.size += arrived.min(step);
            }
        } else {
            // RFC 9260 §7.2.2.
            self.toward_growth += arrived;
            if self.toward_growth >= self.size {
                if was_full {
                    self.toward_growth -= self.size;
                    self.size += step;
                } else {
                    self.toward_growth = self.size;
                }
            }
        }
        if self.in_flight == 0 {
            self.toward_growth = 0;
        }
    }

    /// A few chunks got lost (RFC 9260 §7.2.3). They may be repeated at once.
    pub(super) fn shrink(&mut self, config: &Config) {
        self.threshold = (self.size / 2).max(4 * config.max_chunks());
        self.size = self.threshold;
        self.toward_growth = 0;
        self.may_exceed = true;
    }

    /// Everything on its way got lost (RFC 9260 §7.2.3).
    pub(super) fn collapse(&mut self, config: &Config) {
        self.shrink(config);
        self.size = config.max_chunks();
        self.single = true;
        self.may_exceed = false;
        self.refused = false;
        self.in_flight = 0;
    }

    /// Something arrived again.
    pub(super) fn reopen(&mut self) {
        self.single = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chunks of 1,000 octets at most.
    fn config() -> Config {
        Config {
            max_packet: 1012,
            ..Config::default()
        }
    }

    fn window() -> Window {
        Window::new([192, 0, 2, 1].into(), &config(), Time::ZERO)
    }

    #[test]
    fn a_window_starts_as_large_as_the_standard_allows() {
        assert_eq!(window().size, 4000);
        let long = Config::default(); // 1,228 octets.
        assert_eq!(
            Window::new([1, 1, 1, 1].into(), &long, Time::ZERO).size,
            4404
        );
        let v6 = "2001:db8::1".parse().unwrap();
        assert_eq!(Window::new(v6, &long, Time::ZERO).size, 4344);
    }

    #[test]
    fn a_full_window_grows_fast_and_then_slowly() {
        let mut window = window();
        window.grow(4000, 3999, &config());
        assert_eq!(window.size, 4000, "it was not full");
        window.add(4000);
        window.grow(4000, 4000, &config());
        assert_eq!(window.size, 5000, "by one packet at most");
        window.grow(200, 5000, &config());
        assert_eq!(window.size, 5200);

        window.size = 10_000;
        window.shrink(&config());
        assert_eq!((window.size, window.threshold), (5000, 5000));
        window.grow(1000, 5000, &config());
        assert_eq!(window.size, 6000, "still fast at the threshold");
        for _ in 0..5 {
            window.grow(1000, 6000, &config());
        }
        assert_eq!(window.size, 6000);
        window.grow(1000, 6000, &config());
        assert_eq!(window.size, 7000);
    }

    #[test]
    fn after_a_timeout_one_packet_goes_out_at_a_time() {
        let mut window = window();
        window.add(4000);
        assert!(!window.has_room());
        window.collapse(&config());
        assert_eq!((window.size, window.threshold), (1000, 4000));
        assert!(window.has_room());
        window.add(20);
        assert!(!window.has_room() && !window.has_room_for_lost());
        window.reopen();
        assert!(window.has_room());
    }

    #[test]
    fn a_pause_halves_the_window_with_each_timeout() {
        let second = Duration::from_secs(1);
        let mut window = window();
        window.size = 40_000;
        window.wake(second, &config(), Time::ZERO.after(second / 2));
        assert_eq!(window.size, 40_000);
        window.wake(second, &config(), Time::ZERO.after(second * 3));
        assert_eq!((window.size, window.threshold), (10_000, 40_000));
        window.wake(second, &config(), Time::ZERO.after(second * 1000));
        assert_eq!(window.size, 4000);
    }
}
