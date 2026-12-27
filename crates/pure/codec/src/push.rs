//! How a simulated phone tells the host in a data network to send it
//! [test traffic](crate::load) from time to time, without being asked for each burst.
//!
//! Real phones do something like it when they sign in to a server that sends them messages.
//! The packet is our own format: UDP (IETF RFC 768) in IPv4, with these numbers in its data.
//!
//! | Octets | Say |
//! |---|---|
//! | 2 | How many packets each burst has |
//! | 2 | How long each is |
//! | 8 | The nanoseconds from one burst to the next |
//! | 8 | The virtual time from which this counts, in nanoseconds |
//! | 8 | The virtual time from which nothing is sent |
//! | 8 | The number that decides random times |
//! | 8 | The [number](crate::load::LoadPacket::number) of the first packet |
//! | 1 | Bit 0: the times are random. Bit 1: every packet is sent |
//!
//! The packet decides all times, so the phone knows how much will come.

use alloc::vec::Vec;
use core::{
    fmt,
    net::{Ipv4Addr, SocketAddrV4},
    time::Duration,
};

use rusty_core_types::mix;
use serde::{Deserialize, Serialize};

use crate::{
    load::Burst,
    traffic::{Amount, IpPacket},
    udp::Datagram,
};

/// Where the host waits for orders, one of the ports that nobody can reserve
/// (IETF RFC 6335 §6). The phones use it too.
const PORT: u16 = 50_001;
const LENGTH: usize = 45;
/// The bits of the last octet.
const RANDOM: u8 = 1;
const REAL: u8 = 1 << 1;

/// What a host sends on its own, and how often.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Push {
    burst: Burst,
    every: Duration,
}

/// A [`Push`] has too many packets in a burst, or too little time between two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidPush;

impl fmt::Display for InvalidPush {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a host sends at most {} packets at once on its own, at least {} ms apart",
            Push::MAX_PACKETS,
            Push::MIN_EVERY.as_millis()
        )
    }
}

impl core::error::Error for InvalidPush {}

impl Push {
    /// The most packets in a burst. This is our choice. The UPF keeps as many for a phone that
    /// sleeps.
    pub const MAX_PACKETS: u16 = 32;
    /// The least time between two bursts. This is our choice, so that nobody can make a host
    /// send without end.
    pub const MIN_EVERY: Duration = Duration::from_millis(1);

    /// Says how much is sent, and how often.
    ///
    /// # Errors
    ///
    /// If a number is outside the limits of this type.
    pub const fn new(burst: Burst, every: Duration) -> Result<Self, InvalidPush> {
        if burst.packets() <= Self::MAX_PACKETS && every.as_nanos() >= Self::MIN_EVERY.as_nanos() {
            Ok(Self { burst, every })
        } else {
            Err(InvalidPush)
        }
    }

    /// What is sent each time.
    #[must_use]
    pub const fn burst(self) -> Burst {
        self.burst
    }

    /// The time from one burst to the next, on average if the times are random.
    #[must_use]
    pub const fn every(self) -> Duration {
        self.every
    }
}

/// When a host sends to one phone, and what.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    /// What it sends, and how often.
    pub push: Push,
    /// The virtual time from which this counts. The first burst comes later.
    pub start: Duration,
    /// The virtual time from which nothing is sent.
    pub until: Duration,
    /// Decides the times if they are random. Otherwise, they are always equally far apart.
    pub random: Option<u64>,
    /// Whether every packet is sent. Otherwise one message stands for each burst.
    pub real: bool,
    /// The [number](crate::load::LoadPacket::number) of its first packet.
    pub first: u64,
}

impl Schedule {
    /// The number of the first packet of a burst, counted from 0.
    #[must_use]
    pub fn number(&self, burst: u64) -> u64 {
        let before = burst.saturating_mul(self.push.burst.packets().into());
        self.first.saturating_add(before)
    }

    /// The virtual time of a burst, counted from 0. `None` if there are not so many.
    ///
    /// Random times are one in each stretch of the length [`Push::every`], so two bursts are
    /// up to twice that time apart.
    #[must_use]
    pub fn at(&self, burst: u64) -> Option<Duration> {
        let every = u64::try_from(self.push.every.as_nanos()).ok()?;
        let within = match self.random {
            None => every,
            Some(key) => {
                let part = u128::from(mix(mix(key) ^ burst));
                u64::try_from((part * u128::from(every)) >> 64).ok()?
            }
        };
        let after = burst.checked_mul(every)?.checked_add(within)?;
        let at = self.start.checked_add(Duration::from_nanos(after))?;
        (at < self.until).then_some(at)
    }

    /// Everything that the host sends.
    #[must_use]
    pub fn amount(&self) -> Amount {
        let time = self.until.saturating_sub(self.start).as_nanos();
        // All but the last two stretches are over in any case.
        let stretches = time / self.push.every.as_nanos().max(1);
        let sure = u64::try_from(stretches)
            .unwrap_or(u64::MAX)
            .saturating_sub(1);
        let maybe = (sure..=sure.saturating_add(1)).take_while(|&burst| self.at(burst).is_some());
        let bursts = sure.saturating_add(maybe.count() as u64);
        let Amount { packets, octets } = self.push.burst.amount();
        Amount {
            packets: packets.saturating_mul(bursts),
            octets: octets.saturating_mul(bursts),
        }
    }
}

/// The packet with which a phone tells a host to send to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PushOrder {
    /// The phone.
    pub source: Ipv4Addr,
    /// The host.
    pub destination: Ipv4Addr,
    /// What the host should send, and when.
    pub schedule: Schedule,
}

impl PushOrder {
    /// Reads a packet. `None` if it is anything else, damaged, or only a fragment.
    #[must_use]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        let Datagram {
            source,
            destination,
            data,
        } = Datagram::decode(packet)?;
        if [source.port(), destination.port()] != [PORT; 2] {
            return None;
        }
        let data: &[u8; LENGTH] = data.try_into().ok()?;
        let (numbers, _) = data.split_first_chunk::<4>()?;
        let [p1, p2, o1, o2] = *numbers;
        let burst = Burst::new(u16::from_be_bytes([p1, p2]), u16::from_be_bytes([o1, o2])).ok()?;
        let number = |at: usize| {
            let octets = data.get(at..)?.first_chunk()?;
            Some(u64::from_be_bytes(*octets))
        };
        let nanos = |at| number(at).map(Duration::from_nanos);
        let flags = *data.last()?;
        if flags & !(RANDOM | REAL) != 0 {
            return None;
        }
        Some(Self {
            source: *source.ip(),
            destination: *destination.ip(),
            schedule: Schedule {
                push: Push::new(burst, nanos(4)?).ok()?,
                start: nanos(12)?,
                until: nanos(20)?,
                random: (flags & RANDOM != 0).then_some(number(28)?),
                real: flags & REAL != 0,
                first: number(36)?,
            },
        })
    }

    /// Writes the packet. Times beyond the end of virtual time become the end.
    ///
    /// # Panics
    ///
    /// Never, because the data is short.
    #[must_use]
    pub fn encode(&self) -> IpPacket {
        let Schedule {
            push,
            start,
            until,
            random,
            real,
            first,
        } = self.schedule;
        let mut data = Vec::with_capacity(LENGTH);
        data.extend(push.burst.packets().to_be_bytes());
        data.extend(push.burst.octets().to_be_bytes());
        for time in [push.every, start, until] {
            let nanos = u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
            data.extend(nanos.to_be_bytes());
        }
        data.extend(random.unwrap_or_default().to_be_bytes());
        data.extend(first.to_be_bytes());
        data.push(u8::from(random.is_some()) | (u8::from(real) << 1));
        let packet = Datagram {
            source: SocketAddrV4::new(self.source, PORT),
            destination: SocketAddrV4::new(self.destination, PORT),
            data: &data,
        };
        IpPacket {
            octets: packet.encode().expect("an order is short"),
            stands_for: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn schedule(random: Option<u64>) -> Schedule {
        Schedule {
            push: Push::new(Burst::new(3, 200).unwrap(), 5 * SECOND).unwrap(),
            start: 10 * SECOND,
            until: 60 * SECOND,
            random,
            real: true,
            first: 0x1112_1314_1516_1718,
        }
    }

    fn order() -> PushOrder {
        PushOrder {
            source: Ipv4Addr::new(10, 0, 0, 1),
            destination: Ipv4Addr::new(198, 51, 100, 1),
            schedule: schedule(Some(0x0102_0304_0506_0708)),
        }
    }

    /// The octets from the data on.
    fn changed(changes: &[(usize, u8)]) -> Vec<u8> {
        let packet = order().encode();
        let mut datagram = Datagram::decode(&packet.octets).unwrap();
        let mut data = datagram.data.to_vec();
        for &(at, octet) in changes {
            data[at] = octet;
        }
        datagram.data = &data;
        datagram.encode().unwrap()
    }

    #[test]
    fn an_order_has_every_field_in_its_place() {
        let packet = order().encode();
        assert_eq!(packet.stands_for, None);
        let datagram = Datagram::decode(&packet.octets).unwrap();
        let expected = [
            0, 3, 0, 200, //
            0, 0, 0, 1, 0x2a, 0x05, 0xf2, 0x00, //
            0, 0, 0, 2, 0x54, 0x0b, 0xe4, 0x00, //
            0, 0, 0, 0x0d, 0xf8, 0x47, 0x58, 0x00, //
            1, 2, 3, 4, 5, 6, 7, 8, //
            0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 3,
        ];
        assert_eq!(datagram.data, expected);
        assert_eq!(PushOrder::decode(&packet.octets), Some(order()));
        for (random, real) in [(None, false), (None, true), (Some(0), false)] {
            let schedule = Schedule {
                random,
                real,
                ..order().schedule
            };
            let order = PushOrder {
                schedule,
                ..order()
            };
            assert_eq!(PushOrder::decode(&order.encode().octets), Some(order));
        }
    }

    #[test]
    fn other_packets_are_refused() {
        assert_eq!(PushOrder::decode(&changed(&[])), Some(order()));
        for changes in [
            &[(1, 0)][..],                               // No packets.
            &[(1, 33)],                                  // Too many.
            &[(3, 39)],                                  // Too short.
            &[(7, 0), (8, 0), (9, 0), (10, 0), (11, 9)], // Too often.
            &[(44, 4)],                                  // An unknown flag.
        ] {
            assert_eq!(PushOrder::decode(&changed(changes)), None, "{changes:?}");
        }
        let packet = order().encode();
        let datagram = Datagram::decode(&packet.octets).unwrap();
        let longer = [datagram.data, &[0]].concat();
        for data in [&longer, &longer[..LENGTH - 1]] {
            let other = Datagram { data, ..datagram };
            assert_eq!(PushOrder::decode(&other.encode().unwrap()), None);
        }
        for (from, to) in [(PORT, PORT - 1), (PORT - 1, PORT)] {
            let other = Datagram {
                source: SocketAddrV4::new(order().source, from),
                destination: SocketAddrV4::new(order().destination, to),
                ..datagram
            };
            assert_eq!(PushOrder::decode(&other.encode().unwrap()), None);
        }
    }

    #[test]
    fn a_push_has_limits() {
        let burst = |packets| Burst::new(packets, 100).unwrap();
        let least = Push::MIN_EVERY;
        assert!(Push::new(burst(32), least).is_ok());
        assert_eq!(Push::new(burst(33), least), Err(InvalidPush));
        let less = Duration::from_nanos(999_999);
        assert_eq!(Push::new(burst(1), less), Err(InvalidPush));
    }

    /// All times, as long as there are any.
    fn times(schedule: &Schedule) -> Vec<Duration> {
        (0..).map_while(|burst| schedule.at(burst)).collect()
    }

    #[test]
    fn steady_bursts_are_equally_far_apart() {
        let expected: Vec<_> = (3..12).map(|number| number * 5 * SECOND).collect();
        assert_eq!(times(&schedule(None)), expected);
    }

    #[test]
    fn random_bursts_come_one_in_each_stretch() {
        let times = times(&schedule(Some(7)));
        assert_eq!(times.len(), 10);
        for (stretch, at) in (2..).zip(&times) {
            let start = stretch * 5 * SECOND;
            assert!((start..start + 5 * SECOND).contains(at), "{at:?}");
        }
        let within = |at: &Duration| at.as_nanos() % 5_000_000_000;
        assert!(
            times
                .windows(2)
                .all(|pair| within(&pair[0]) != within(&pair[1]))
        );
        assert_ne!(times, self::times(&schedule(Some(8))));
    }

    #[test]
    fn the_amount_is_that_of_all_bursts() {
        for random in [None, Some(1), Some(2), Some(3)] {
            // The end is anywhere in a stretch, also at its edges, or before the start.
            for until in (8_000..32_000).step_by(500) {
                let schedule = Schedule {
                    until: Duration::from_millis(until),
                    ..schedule(random)
                };
                let bursts = times(&schedule).len() as u64;
                let expected = Amount {
                    packets: bursts * 3,
                    octets: bursts * 600,
                };
                assert_eq!(schedule.amount(), expected, "{random:?}, {until}");
            }
        }
    }

    #[test]
    fn each_burst_goes_on_with_the_numbers_of_the_one_before() {
        let first = schedule(None).first;
        for (burst, expected) in [(0, first), (1, first + 3), (7, first + 21)] {
            assert_eq!(schedule(None).number(burst), expected);
        }
        assert_eq!(schedule(None).number(u64::MAX), u64::MAX);
    }

    #[test]
    fn times_beyond_all_numbers_do_not_come() {
        let mut schedule = schedule(None);
        schedule.until = Duration::MAX;
        assert_eq!(schedule.at(u64::MAX), None);
        schedule.push.every = Duration::MAX;
        assert_eq!(schedule.at(0), None);
        assert_eq!(schedule.amount(), Amount::default());
        assert!(
            PushOrder {
                schedule,
                ..order()
            }
            .encode()
            .octets
            .len()
                > LENGTH
        );
    }
}
