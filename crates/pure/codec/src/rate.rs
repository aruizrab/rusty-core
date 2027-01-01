//! Whether traffic keeps to a highest bit rate, such as that of a data session. The phone, the gNB and
//! the UPF all have to find that out (TS 23.501 §5.7.1.8), so they do it in the same way.
//!
//! A rate is an average over a [window](RateLimit::window). So traffic can be faster for a moment: after a quiet
//! time, as much as the rate allows in one window can pass at once. Then only as much passes as the rate allows,
//! however long it lasts. Nothing waits. How exactly to measure is not standardized, so this is our choice. It is
//! what routers call a token bucket.

use core::time::Duration;

use rusty_core_node::Time;
use serde::{Deserialize, Serialize};

use crate::traffic::{Amount, Example};

/// The window of the rates of data sessions and phones (TS 24.501 §6.2.5.1.2, TS 23.501 §5.7.2.6).
pub const WINDOW: Duration = Duration::from_secs(2);

/// What an octet needs, in billionths of a bit. A rate of so many bits per second does so many of these in each
/// nanosecond.
const OCTET: u128 = 8_000_000_000;

/// A highest bit rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimit {
    /// Bits per second, of IP packets without the headers of tunnels. Zero lets nothing pass.
    pub rate: u64,
    /// The time over which it is measured.
    pub window: Duration,
}

impl RateLimit {
    /// How long so much takes at this rate, in nanoseconds.
    fn time_for(self, octets: u64) -> u64 {
        // At a rate of zero, only nothing passes.
        let nanos = (u128::from(octets) * OCTET).div_ceil(u128::from(self.rate.max(1)));
        u64::try_from(nanos).unwrap_or(u64::MAX)
    }

    /// How many octets fit into this time.
    fn octets_in(self, time: Duration) -> u64 {
        let octets = time.as_nanos().saturating_mul(u128::from(self.rate)) / OCTET;
        u64::try_from(octets).unwrap_or(u64::MAX)
    }
}

/// What passed one limit so far, in one direction.
///
/// It is the moment when all of that would be through if it went at exactly the rate. So when the rate changes,
/// what passed before counts as if it had been so much time at the new rate, and nobody has to wait for long
/// because the rate was higher before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Passed(Time);

impl Passed {
    /// How much of this traffic may pass now: all of it, or the first packets of what it stands for. A packet
    /// that is larger than all that fits into the window may pass when nothing else counts any more.
    #[must_use]
    pub fn allows(self, limit: RateLimit, now: Time, traffic: Example) -> Amount {
        let all = traffic.amount;
        if limit.rate == 0 {
            return Amount::default();
        }
        let begin = self.begin(now, traffic);
        let time = limit.window.saturating_add(now.since(begin));
        let room = limit.octets_in(time.saturating_sub(begin.since(now)));
        if all.octets <= room {
            return all;
        }
        let each = all.octets.div_ceil(all.packets.max(1));
        let is_free = self.0 <= now;
        let packets = (room / each).max(is_free.into()).min(all.packets);
        Amount {
            packets,
            octets: packets.saturating_mul(each).min(all.octets),
        }
    }

    /// Counts what passes: `amount`, the first of this traffic.
    pub fn add(&mut self, limit: RateLimit, now: Time, traffic: Example, amount: Amount) {
        let time = Duration::from_nanos(limit.time_for(amount.octets));
        self.0 = self.begin(now, traffic).after(time);
    }

    /// Lets through as much as may pass now, and counts it.
    pub fn pass(&mut self, limit: RateLimit, now: Time, traffic: Example) -> Amount {
        let amount = self.allows(limit, now, traffic);
        if amount.packets > 0 {
            self.add(limit, now, traffic, amount);
        }
        amount
    }

    /// From when on this traffic counts. Its packets came one after the other until now.
    fn begin(self, now: Time, traffic: Example) -> Time {
        let first = Time::from_nanos(now.as_nanos().saturating_sub(traffic.over_ns.into()));
        self.0.max(first)
    }
}

/// The way that a packet goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Way {
    /// From the phone.
    Uplink,
    /// To the phone.
    Downlink,
}

/// What passed a limit that both directions have, each for itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BothWays {
    uplink: Passed,
    downlink: Passed,
}

impl BothWays {
    /// What passed in one direction.
    pub const fn of(&mut self, way: Way) -> &mut Passed {
        match way {
            Way::Uplink => &mut self.uplink,
            Way::Downlink => &mut self.downlink,
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    /// 1 Mbit/s, so two seconds have room for 250,000 octets.
    const MEGABIT: RateLimit = RateLimit {
        rate: 1_000_000,
        window: WINDOW,
    };

    fn at(millis: u64) -> Time {
        Time::ZERO.after(Duration::from_millis(millis))
    }

    fn burst(packets: u64, each: u64) -> Example {
        let octets = packets * each;
        Amount { packets, octets }.into()
    }

    /// Lets traffic through, and returns how many packets passed.
    fn send(passed: &mut Passed, limit: RateLimit, now: Time, traffic: Example) -> u64 {
        passed.pass(limit, now, traffic).packets
    }

    #[test]
    fn two_seconds_worth_pass_at_once_and_then_the_rate() {
        let mut passed = Passed::default();
        let start = at(5000);
        assert_eq!(send(&mut passed, MEGABIT, start, burst(300, 1000)), 250);
        assert_eq!(send(&mut passed, MEGABIT, start, burst(1, 1000)), 0);
        // 8 ms for each.
        assert_eq!(send(&mut passed, MEGABIT, at(5007), burst(1, 1000)), 0);
        assert_eq!(send(&mut passed, MEGABIT, at(5008), burst(1, 1000)), 1);
        assert_eq!(send(&mut passed, MEGABIT, at(5108), burst(100, 1000)), 12);
        // A quiet time longer than the window gives nothing more.
        assert_eq!(
            send(&mut passed, MEGABIT, at(99_000), burst(999, 1000)),
            250
        );
    }

    /// The messages for many packets pass as many as these packets on their own.
    #[test]
    fn a_burst_passes_as_its_packets_would() {
        for (rate, each) in [
            (64_000, 100),
            (1_000_000, 1358),
            (99_999_000, 1500),
            (7_000, 60),
        ] {
            let limit = RateLimit { rate, ..MEGABIT };
            let (mut whole, mut single) = (Passed::default(), Passed::default());
            let all: Vec<_> = (0..40)
                .map(|number| (at(number * number * 13), 7 * number))
                .collect();
            for (now, packets) in all {
                let together = send(&mut whole, limit, now, burst(packets, each));
                let mut one = || send(&mut single, limit, now, burst(1, each));
                let alone: u64 = (0..packets).map(|_| one()).sum();
                assert_eq!(together, alone, "{rate} {each} {now}");
            }
            // Each time is rounded up to a nanosecond.
            assert_eq!(whole.0.since(single.0), Duration::ZERO);
            assert!(single.0.since(whole.0) < Duration::from_micros(10));
        }
    }

    /// Its packets came during the last ten milliseconds, so what the rate allowed then counts.
    #[test]
    fn packets_that_came_over_some_time_use_that_time() {
        let traffic = Example {
            over_ns: 10_000_000,
            ..burst(300, 1000)
        };
        let mut passed = Passed::default();
        // 1,250 octets more, and one packet of them is whole.
        assert_eq!(send(&mut passed, MEGABIT, at(5000), traffic), 251);
        // That time is used now.
        assert_eq!(send(&mut passed, MEGABIT, at(5000), traffic), 0);
        // At the start of a run, there was no time before.
        assert_eq!(
            Passed::default().allows(MEGABIT, at(0), traffic).packets,
            250
        );
    }

    /// Otherwise it could never pass.
    #[test]
    fn a_packet_larger_than_the_window_passes_after_a_quiet_time() {
        let slow = RateLimit {
            rate: 1000,
            ..MEGABIT
        };
        let mut passed = Passed::default();
        assert_eq!(send(&mut passed, slow, at(1000), burst(3, 1000)), 1);
        // 1,000 octets take 8 s.
        assert_eq!(send(&mut passed, slow, at(8999), burst(1, 1000)), 0);
        assert_eq!(send(&mut passed, slow, at(9000), burst(1, 1000)), 1);
    }

    #[test]
    fn the_last_packet_can_be_smaller() {
        let amount = Amount {
            packets: 3,
            octets: 2500,
        };
        let limit = RateLimit {
            rate: 8000,
            ..MEGABIT
        };
        let two = Amount {
            packets: 2,
            octets: 1668,
        };
        assert_eq!(Passed::default().allows(limit, at(0), amount.into()), two);
        let limit = RateLimit {
            rate: 10_000,
            ..MEGABIT
        };
        assert_eq!(
            Passed::default().allows(limit, at(0), amount.into()),
            amount
        );
    }

    /// What passed at a high rate does not block a low one for long, and the other way around.
    #[test]
    fn after_a_change_the_new_rate_counts() {
        let slow = RateLimit {
            rate: 100_000,
            ..MEGABIT
        };
        let mut passed = Passed::default();
        assert_eq!(send(&mut passed, MEGABIT, at(0), burst(999, 1000)), 250);
        assert_eq!(send(&mut passed, slow, at(0), burst(1, 1000)), 0);
        // One second at the new rate.
        assert_eq!(send(&mut passed, slow, at(1000), burst(99, 1000)), 12);
    }

    #[test]
    fn extreme_numbers_do_no_harm() {
        let nothing = RateLimit { rate: 0, ..MEGABIT };
        let huge = Example::from(Amount {
            packets: u64::MAX,
            octets: u64::MAX,
        });
        for traffic in [burst(1, 1), burst(1, 0), huge] {
            assert_eq!(Passed::default().allows(nothing, at(1), traffic).packets, 0);
        }
        let highest = RateLimit {
            rate: u64::MAX,
            window: Duration::MAX,
        };
        assert_eq!(
            Passed::default().allows(highest, Time::MAX, huge),
            huge.amount
        );
        // What a message stands for is only a claim.
        let none = Amount {
            packets: 0,
            octets: u64::MAX,
        };
        assert_eq!(
            Passed::default()
                .allows(MEGABIT, at(1), none.into())
                .packets,
            0
        );
        let mut passed = Passed::default();
        passed.add(MEGABIT, at(1), huge, huge.amount);
        assert_eq!(passed.0, Time::MAX);
        assert_eq!(send(&mut passed, MEGABIT, at(9999), burst(1, 1)), 0);
    }
}
