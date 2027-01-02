//! Streams of [test traffic](crate::load): what a phone and a host send each other for one app, how
//! much and how often, and the packet with which a phone orders a stream that the host begins.
//!
//! The phone and the host draw random times and sizes from the same [`Key`]. So a phone knows what will
//! come without being told.
//!
//! Real phones do something like an order when they sign in to a server that sends them messages. The
//! packet is our own format: UDP (IETF RFC 768) in IPv4, to the port 49999 of the host. Its data are
//! octets that say of what kind the next numbers are, and these numbers, with 8 octets each. See
//! [`Order::encode`].

use alloc::vec::Vec;
use core::{net::SocketAddrV4, time::Duration};

use rusty_core_types::{Random, below, mix};
use serde::{Deserialize, Serialize};

use crate::{
    load::{Burst, stream_of},
    traffic::{Amount, IpPacket},
    udp::Datagram,
};

/// Where the host waits for orders, one of the ports that nobody can reserve (IETF RFC 6335 §6).
pub const ORDER_PORT: u16 = 49_999;

/// How many streams a phone can have at once. This is our choice. Each needs a port of its own.
pub const MAX_STREAMS: usize = 32;

/// What a stream sends, and when. A burst from the phone can have an answer. Without bursts from the
/// phone, the host begins by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stream {
    /// The nanoseconds from one burst to the next.
    pub every: Random,
    /// When the first one comes.
    pub first: First,
    /// What the phone sends.
    pub uplink: Option<Size>,
    /// What the host sends.
    pub downlink: Option<Size>,
}

/// How long after the start of a stream its first burst comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum First {
    /// As long as from one burst to the next.
    Every,
    /// So many nanoseconds.
    After(u64),
    /// A random time within that from one burst to the next, always the same for a phone.
    Within,
}

/// How large the bursts of a stream are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Size {
    /// So many packets of this length.
    Packets(Random, Random),
    /// So many octets.
    Octets(Random),
    /// What so many bits per second give until the next burst.
    Rate(Random),
}

/// What decides all random numbers of a stream of one phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    /// Of the phone and the name of the stream. No other stream has the same.
    pub stream: u64,
    /// How often the stream started before, so that it is not the same again.
    pub turn: u64,
}

/// What a number is for.
#[derive(Clone, Copy)]
enum Purpose {
    Every,
    First,
    Uplink,
    UplinkLength,
    Downlink,
    DownlinkLength,
}

impl Key {
    /// `phone` belongs to a phone and `stream` to the name of a stream.
    #[must_use]
    pub const fn new(phone: u64, stream: u64) -> Self {
        Self {
            stream: mix(mix(phone) ^ stream),
            turn: 0,
        }
    }

    /// The bits for the number of a burst.
    const fn bits(self, purpose: Purpose, burst: u64) -> u64 {
        let turn = mix(self.stream ^ self.turn);
        mix(mix(turn ^ purpose as u64) ^ burst)
    }
}

impl Size {
    /// The burst with this number, if it takes so long until the next. A draw beyond the limits of a
    /// burst becomes the nearest that is possible.
    fn burst(self, key: Key, purposes: [Purpose; 2], burst: u64, until_next: u64) -> Burst {
        let [first, second] = purposes.map(|purpose| key.bits(purpose, burst));
        match self {
            Self::Packets(packets, octets) => Burst::near(packets.draw(first), octets.draw(second)),
            Self::Octets(octets) => Burst::of_size(octets.draw(first)),
            Self::Rate(rate) => {
                let bits = u128::from(rate.draw(first)) * u128::from(until_next) / 1_000_000_000;
                Burst::of_size(u64::try_from(bits / 8).unwrap_or(u64::MAX))
            }
        }
    }

    /// Whether the size depends on the time.
    const fn is_rate(self) -> bool {
        matches!(self, Self::Rate(_))
    }

    /// The one size that all bursts have, if they are all alike.
    const fn is_fixed(self) -> bool {
        matches!(
            self,
            Self::Packets(Random::Fixed(_), Random::Fixed(_))
                | Self::Octets(Random::Fixed(_))
                | Self::Rate(Random::Fixed(_))
        )
    }
}

impl Stream {
    /// The nanoseconds from the burst before to the one with this number, which counts from 0. Before
    /// the first one, it is the time since the start.
    #[must_use]
    pub fn wait(&self, key: Key, burst: u64) -> Duration {
        let nanos = match self.first {
            First::After(nanos) if burst == 0 => nanos,
            First::Within if burst == 0 => {
                let key = Key { turn: 0, ..key };
                below(self.every(key, 0), key.bits(Purpose::First, 0))
            }
            _ => self.every(key, burst),
        };
        Duration::from_nanos(nanos)
    }

    /// The place before the first burst that is not before `now`, after all that would have come from this
    /// place on, and whether that is it. Looks at no more bursts than [`Schedule::AT_ONCE`] in one go, if
    /// the time between them is random.
    #[must_use]
    pub fn skip(&self, key: Key, mut place: Place, now: Duration) -> (Place, bool) {
        for _ in 0..Schedule::AT_ONCE {
            let at = place.at.saturating_add(self.wait(key, place.burst));
            if at >= now {
                return (place, true);
            }
            place = Place {
                burst: place.burst.saturating_add(1),
                at,
            };
            if let Random::Fixed(every) = self.every {
                let every = u128::from(every.max(1));
                let missed = now.saturating_sub(at).as_nanos().saturating_sub(1) / every;
                let nanos = u64::try_from(missed.saturating_mul(every)).unwrap_or(u64::MAX);
                let missed = u64::try_from(missed).unwrap_or(u64::MAX);
                let place = Place {
                    burst: place.burst.saturating_add(missed),
                    at: at.saturating_add(Duration::from_nanos(nanos)),
                };
                return (place, true);
            }
        }
        (place, false)
    }

    /// At least one nanosecond, because time could stand still without any.
    fn every(&self, key: Key, burst: u64) -> u64 {
        self.every.draw(key.bits(Purpose::Every, burst)).max(1)
    }

    fn burst(&self, size: Size, key: Key, purposes: [Purpose; 2], burst: u64) -> Burst {
        let until_next = if size.is_rate() {
            self.every(key, burst.saturating_add(1))
        } else {
            0
        };
        size.burst(key, purposes, burst, until_next)
    }

    /// What the phone sends in the burst with this number.
    #[must_use]
    pub fn uplink(&self, key: Key, burst: u64) -> Option<Burst> {
        let purposes = [Purpose::Uplink, Purpose::UplinkLength];
        Some(self.burst(self.uplink?, key, purposes, burst))
    }

    /// What the host sends in it.
    #[must_use]
    pub fn downlink(&self, key: Key, burst: u64) -> Option<Burst> {
        let purposes = [Purpose::Downlink, Purpose::DownlinkLength];
        Some(self.burst(self.downlink?, key, purposes, burst))
    }
}

/// A stream that a host begins, for one phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    /// What it sends, and when. Only `downlink` matters.
    pub stream: Stream,
    /// Decides the random numbers.
    pub key: Key,
    /// The virtual time from which it counts.
    pub start: Duration,
    /// The virtual time from which nothing is sent.
    pub until: Duration,
    /// Whether every packet is sent. Otherwise one message stands for each burst.
    pub real: bool,
    /// The [number](crate::load::LoadPacket::number) of its first packet.
    pub number: u64,
    /// The number of the next burst, so that a stream can go on where it would be by now. `start` is
    /// then the time of the burst before it.
    pub burst: u64,
    /// Counts the orders for this turn of the stream. A later one replaces those before it, for example
    /// to end the stream.
    pub revision: u64,
    /// Whether it is a habit of the phone. Then it goes on as planned whatever delayed the order, so that is not
    /// the cause of its bursts.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub is_habit: bool,
}

impl Schedule {
    /// The least time between two bursts of a host, on average and as the median. This is our choice,
    /// so that nobody can make it send without end.
    pub const MIN_EVERY: Duration = Duration::from_millis(1);

    /// How many bursts somebody [counts](Self::count) in one go. This is our choice. A long run can have so many
    /// that counting them all would take forever, and nothing else happens meanwhile.
    pub const AT_ONCE: usize = 1024;

    /// Whether a host may begin bursts as often as this.
    #[must_use]
    pub fn allows(every: Random) -> bool {
        // With a much smaller median, a limit can take away nearly all of the average.
        let median = match every {
            Random::LogNormal { median, .. } => median,
            _ => u64::MAX,
        };
        u128::from(every.average().min(median)) >= Self::MIN_EVERY.as_nanos()
    }

    /// Counts what the host sends from this place on, but no more bursts than [`AT_ONCE`](Self::AT_ONCE), if
    /// they are not all alike. Then it also returns the place from which to go on.
    #[must_use]
    pub fn count(&self, mut place: Place) -> (Amount, Option<Place>) {
        let mut all = Amount::default();
        for _ in 0..Self::AT_ONCE {
            let at = (place.at).saturating_add(self.stream.wait(self.key, place.burst));
            let Some(burst) = self
                .stream
                .downlink(self.key, place.burst)
                .filter(|_| at < self.until)
            else {
                return (all, None);
            };
            let amount = burst.amount();
            // This is all there is to know if all are alike, however many there are.
            if let (Random::Fixed(every), Some(true)) =
                (self.stream.every, self.stream.downlink.map(Size::is_fixed))
            {
                let left = self.until.saturating_sub(at).as_nanos();
                let bursts = left.div_ceil(u128::from(every.max(1)));
                let bursts = u64::try_from(bursts).unwrap_or(u64::MAX);
                let rest = Amount {
                    packets: amount.packets.saturating_mul(bursts),
                    octets: amount.octets.saturating_mul(bursts),
                };
                return (rest, None);
            }
            all = all.plus(amount);
            place = Place {
                burst: place.burst.saturating_add(1),
                at,
            };
        }
        (all, Some(place))
    }

    /// Counts the bursts from this place on that have the first so many packets, but no more bursts than
    /// [`AT_ONCE`](Self::AT_ONCE), if they are not all alike.
    #[must_use]
    pub fn count_packets(&self, place: Place, packets: u64) -> Amount {
        let bursts = (place.burst..=u64::MAX).take(Self::AT_ONCE);
        let mut all = Amount::default();
        for burst in bursts {
            let Some(burst) = self.stream.downlink(self.key, burst) else {
                break;
            };
            let amount = burst.amount();
            if self.stream.downlink.is_some_and(Size::is_fixed)
                && matches!(self.stream.every, Random::Fixed(_))
            {
                let bursts = packets.div_ceil(amount.packets.max(1));
                return Amount {
                    packets: amount.packets.saturating_mul(bursts),
                    octets: amount.octets.saturating_mul(bursts),
                };
            }
            if all.packets >= packets {
                break;
            }
            all = all.plus(amount);
        }
        all
    }

    /// The place before its next burst.
    #[must_use]
    pub const fn beginning(&self) -> Place {
        Place {
            burst: self.burst,
            at: self.start,
        }
    }
}

/// How far somebody has come in a [`Schedule`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// The number of the next burst.
    pub burst: u64,
    /// The virtual time of the burst before it, or of the start.
    pub at: Duration,
}

/// The packet with which a phone tells a host to begin a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Order {
    /// The phone, with the [port of the stream](crate::load::port_of).
    pub source: SocketAddrV4,
    /// The host, with [`ORDER_PORT`].
    pub destination: SocketAddrV4,
    /// What the host should send, and when.
    pub schedule: Schedule,
}

impl Order {
    /// Reads a packet. `None` if it is anything else, damaged, or only a fragment.
    #[must_use]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        let Datagram {
            source,
            destination,
            data,
        } = Datagram::decode(packet)?;
        if destination.port() != ORDER_PORT || stream_of(source.port()).is_none() {
            return None;
        }
        let mut reader = Reader(data);
        let every = reader.random()?;
        let first = match (reader.octet()?, reader.number()?) {
            (0, 0) => First::Every,
            (1, nanos) => First::After(nanos),
            (2, 0) => First::Within,
            _ => return None,
        };
        let downlink = match (reader.octet()?, reader.random()?, reader.random()?) {
            (0, packets, octets) => Size::Packets(packets, octets),
            (1, octets, Random::Fixed(0)) => Size::Octets(octets),
            (2, rate, Random::Fixed(0)) => Size::Rate(rate),
            _ => return None,
        };
        let mut schedule = Schedule {
            stream: Stream {
                every,
                first,
                uplink: None,
                downlink: Some(downlink),
            },
            key: Key {
                stream: reader.number()?,
                turn: reader.number()?,
            },
            start: Duration::from_nanos(reader.number()?),
            until: Duration::from_nanos(reader.number()?),
            number: reader.number()?,
            real: false,
            burst: 0,
            revision: 0,
            is_habit: false,
        };
        (schedule.real, schedule.is_habit) = match reader.octet()? {
            0 => (false, false),
            1 => (true, false),
            2 => (false, true),
            3 => (true, true),
            _ => return None,
        };
        if !reader.0.is_empty() {
            schedule.burst = reader.number()?;
            schedule.revision = reader.number()?;
            if (schedule.burst, schedule.revision) == (0, 0) {
                // There is only one way to write each order.
                return None;
            }
        }
        (reader.0.is_empty() && Schedule::allows(every)).then_some(Self {
            source,
            destination,
            schedule,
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
            stream,
            key,
            start,
            until,
            real,
            number,
            burst,
            revision,
            is_habit,
        } = self.schedule;
        let mut data = Vec::with_capacity(170);
        write_random(stream.every, &mut data);
        let (kind, nanos) = match stream.first {
            First::Every => (0, 0),
            First::After(nanos) => (1, nanos),
            First::Within => (2, 0),
        };
        data.push(kind);
        write([nanos], &mut data);
        let nothing = Random::Fixed(0);
        let (kind, one, other) = match stream.downlink {
            Some(Size::Packets(packets, octets)) => (0, packets, octets),
            Some(Size::Octets(octets)) => (1, octets, nothing),
            Some(Size::Rate(rate)) => (2, rate, nothing),
            None => (u8::MAX, nothing, nothing),
        };
        data.push(kind);
        write_random(one, &mut data);
        write_random(other, &mut data);
        let [start, until] =
            [start, until].map(|time| u64::try_from(time.as_nanos()).unwrap_or(u64::MAX));
        write([key.stream, key.turn, start, until, number], &mut data);
        data.push(u8::from(real) | u8::from(is_habit) << 1);
        if (burst, revision) != (0, 0) {
            write([burst, revision], &mut data);
        }
        let packet = Datagram {
            source: self.source,
            destination: self.destination,
            data: &data,
        };
        IpPacket {
            octets: packet.encode().expect("an order is short"),
            stands_for: None,
            departure: None,
        }
    }
}

/// Stands for no limit, because nothing is higher.
const NO_LIMIT: u64 = u64::MAX;

fn write<const N: usize>(numbers: [u64; N], data: &mut Vec<u8>) {
    data.extend(numbers.iter().flat_map(|number| number.to_be_bytes()));
}

/// An octet for its kind and three numbers.
fn write_random(random: Random, data: &mut Vec<u8>) {
    let (kind, numbers) = match random {
        Random::Fixed(value) => (0, [value, 0, 0]),
        Random::Uniform { from, to } => (1, [from, to, 0]),
        Random::Exponential { average, at_most } => (2, [average, at_most.unwrap_or(NO_LIMIT), 0]),
        Random::LogNormal {
            median,
            average,
            at_most,
        } => (3, [median, average, at_most.unwrap_or(NO_LIMIT)]),
    };
    data.push(kind);
    write(numbers, data);
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn octet(&mut self) -> Option<u8> {
        let (octet, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*octet)
    }

    fn number(&mut self) -> Option<u64> {
        let (octets, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(u64::from_be_bytes(*octets))
    }

    fn random(&mut self) -> Option<Random> {
        let kind = self.octet()?;
        let numbers = (self.number()?, self.number()?, self.number()?);
        let limit = |number| (number != NO_LIMIT).then_some(number);
        let random = match (kind, numbers) {
            (0, (value, 0, 0)) => Random::Fixed(value),
            (1, (from, to, 0)) => Random::Uniform { from, to },
            (2, (average, at_most, 0)) => Random::Exponential {
                average,
                at_most: limit(at_most),
            },
            (3, (median, average, at_most)) => Random::LogNormal {
                median,
                average,
                at_most: limit(at_most),
            },
            _ => return None,
        };
        random.is_possible().then_some(random)
    }
}

#[cfg(test)]
mod tests {
    use core::net::Ipv4Addr;

    use super::*;
    use crate::load::{PORT, port_of};

    const SECOND: u64 = 1_000_000_000;

    fn key() -> Key {
        Key::new(1, 2)
    }

    fn stream() -> Stream {
        Stream {
            every: Random::Fixed(5 * SECOND),
            first: First::Every,
            uplink: None,
            downlink: Some(Size::Packets(Random::Fixed(3), Random::Fixed(200))),
        }
    }

    fn schedule(stream: Stream) -> Schedule {
        Schedule {
            stream,
            key: key(),
            start: Duration::from_secs(10),
            until: Duration::from_secs(60),
            real: true,
            number: 0x1112_1314_1516,
            burst: 0,
            revision: 0,
            is_habit: false,
        }
    }

    fn order(stream: Stream) -> Order {
        Order {
            source: SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), port_of(3)),
            destination: SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 1), ORDER_PORT),
            schedule: schedule(stream),
        }
    }

    const EACH: [Random; 4] = [
        Random::Fixed(3 * SECOND),
        Random::Uniform {
            from: SECOND,
            to: 3 * SECOND,
        },
        Random::Exponential {
            average: SECOND,
            at_most: Some(4 * SECOND),
        },
        Random::LogNormal {
            median: SECOND,
            average: 2 * SECOND,
            at_most: None,
        },
    ];

    #[test]
    fn an_order_arrives_as_it_was_written() {
        for every in EACH {
            for first in [First::Every, First::After(7), First::Within] {
                for size in [
                    Size::Packets(every, Random::Fixed(9)),
                    Size::Octets(every),
                    Size::Rate(every),
                ] {
                    let order = order(Stream {
                        every,
                        first,
                        uplink: None,
                        downlink: Some(size),
                    });
                    for (real, is_habit) in
                        [(false, false), (true, false), (false, true), (true, true)]
                    {
                        let mut order = order;
                        (order.schedule.real, order.schedule.is_habit) = (real, is_habit);
                        let packet = order.encode();
                        assert_eq!(Order::decode(&packet.octets), Some(order));
                        assert_eq!(packet.octets.len(), 28 + 25 + 9 + 51 + 41);
                    }
                }
            }
        }
    }

    #[test]
    fn a_wrong_order_is_refused() {
        let encoded = |stream| order(stream).encode().octets;
        assert_eq!(Order::decode(&encoded(stream())[..100]), None);
        for (every, is_valid) in [(999_999, false), (1_000_000, true)] {
            let every = Random::Fixed(every);
            let order = encoded(Stream { every, ..stream() });
            assert_eq!(Order::decode(&order).is_some(), is_valid);
        }
        // What the average alone does not show.
        let log_normal = |median, at_most| Random::LogNormal {
            median,
            average: SECOND,
            at_most,
        };
        for (every, is_valid) in [
            (log_normal(1_000_000, None), true),
            (log_normal(999_999, None), false),
            (log_normal(0, None), false),
            (log_normal(1_000_000, Some(SECOND)), false),
        ] {
            let order = encoded(Stream { every, ..stream() });
            assert_eq!(Order::decode(&order).is_some(), is_valid, "{every:?}");
        }
        let impossible = Random::Uniform { from: 2, to: 1 };
        let fixed = Random::Fixed(100);
        for size in [
            Size::Packets(impossible, fixed),
            Size::Packets(fixed, impossible),
            Size::Octets(impossible),
            Size::Rate(impossible),
        ] {
            let downlink = Some(size);
            let order = encoded(Stream {
                downlink,
                ..stream()
            });
            assert_eq!(Order::decode(&order), None, "{size:?}");
        }
        let nothing = Stream {
            downlink: None,
            ..stream()
        };
        assert_eq!(Order::decode(&encoded(nothing)), None);
        let elsewhere = Order {
            destination: SocketAddrV4::new(Ipv4Addr::LOCALHOST, PORT),
            ..order(stream())
        };
        assert_eq!(Order::decode(&elsewhere.encode().octets), None);
        // No stream of a phone uses this port.
        let stranger = Order {
            source: SocketAddrV4::new(Ipv4Addr::LOCALHOST, PORT - 1),
            ..order(stream())
        };
        assert_eq!(Order::decode(&stranger.encode().octets), None);
        // Each octet of the data that says a kind.
        let valid = encoded(stream());
        let datagram = Datagram::decode(&valid).unwrap();
        for at in [0, 25, 34, 35, 60, datagram.data.len() - 1] {
            let mut data = datagram.data.to_vec();
            data[at] = 9;
            let changed = Datagram {
                data: &data,
                ..datagram
            };
            assert_eq!(Order::decode(&changed.encode().unwrap()), None, "{at}");
        }
        let mut longer = datagram.data.to_vec();
        longer.push(0);
        let longer = Datagram {
            data: &longer,
            ..datagram
        };
        assert_eq!(Order::decode(&longer.encode().unwrap()), None);
    }

    #[test]
    fn the_first_burst_comes_when_the_stream_says() {
        let first = |first| {
            let stream = Stream { first, ..stream() };
            stream.wait(key(), 0).as_nanos()
        };
        assert_eq!(first(First::Every), u128::from(5 * SECOND));
        assert_eq!(first(First::After(0)), 0);
        let within = |phone| {
            let stream = Stream {
                first: First::Within,
                ..stream()
            };
            let key = Key::new(phone, 2);
            let again = Key { turn: 1, ..key };
            assert_eq!(stream.wait(key, 0), stream.wait(again, 0));
            u64::try_from(stream.wait(key, 0).as_nanos()).unwrap()
        };
        let all: Vec<_> = (0..1000).map(within).collect();
        assert!(all.iter().all(|&nanos| nanos < 5 * SECOND));
        let average = all.iter().sum::<u64>() / 1000;
        assert!(average.abs_diff(5 * SECOND / 2) < SECOND / 10, "{average}");
    }

    #[test]
    fn every_random_number_is_another_one() {
        let random = Random::Uniform {
            from: 0,
            to: u64::MAX - 1,
        };
        let stream = Stream {
            every: random,
            first: First::Every,
            uplink: None,
            downlink: None,
        };
        let turn = Key { turn: 1, ..key() };
        let mut numbers: Vec<_> = [key(), turn, Key::new(2, 2), Key::new(1, 3)]
            .into_iter()
            .flat_map(|key| (0..100).map(move |burst| stream.wait(key, burst)))
            .collect();
        for purpose in [
            Purpose::First,
            Purpose::Uplink,
            Purpose::UplinkLength,
            Purpose::Downlink,
            Purpose::DownlinkLength,
        ] {
            numbers.push(Duration::from_nanos(random.draw(key().bits(purpose, 0))));
        }
        let count = numbers.len();
        numbers.sort_unstable();
        numbers.dedup();
        assert_eq!(numbers.len(), count);
    }

    #[test]
    fn time_goes_on_between_bursts() {
        let every = Random::Uniform { from: 0, to: 2 };
        let stream = Stream { every, ..stream() };
        let waits = (0..100).map(|burst| stream.wait(key(), burst));
        assert_eq!(waits.min(), Some(Duration::from_nanos(1)));
    }

    #[test]
    fn a_rate_gives_what_fits_until_the_next_burst() {
        for every in EACH {
            let stream = Stream {
                every,
                first: First::Every,
                uplink: Some(Size::Rate(Random::Fixed(4_000_000))),
                downlink: Some(Size::Rate(Random::Fixed(1_000_000))),
            };
            let (mut nanos, mut sent) = (0, [0, 0]);
            for burst in 0..1000 {
                let wait = stream.wait(key(), burst + 1).as_nanos();
                nanos += wait;
                let uplink = u128::from(stream.uplink(key(), burst).unwrap().amount().octets);
                let expected = wait * 4_000_000 / 8 / 1_000_000_000;
                let limits = [Burst::MIN_OCTETS.into(), Burst::MAX_SIZE.into()];
                assert!(uplink == expected || limits.contains(&uplink) || uplink - expected < 40);
                sent[0] += uplink;
                sent[1] += u128::from(stream.downlink(key(), burst).unwrap().amount().octets);
            }
            for (sent, rate) in sent.into_iter().zip([4_000_000, 1_000_000]) {
                let expected = nanos * rate / 8 / 1_000_000_000;
                // Only what is cut and the shortest packets differ.
                assert!(
                    sent.abs_diff(expected) * 50 < expected,
                    "{every:?} {sent} {expected}"
                );
            }
        }
    }

    /// What a host really sends, one burst after the other.
    fn walk(schedule: &Schedule) -> Amount {
        let (mut at, mut all) = (schedule.start, Amount::default());
        for burst in 0.. {
            at += schedule.stream.wait(schedule.key, burst);
            if at >= schedule.until {
                break;
            }
            let burst = schedule.stream.downlink(schedule.key, burst);
            all = all.plus(burst.unwrap().amount());
        }
        all
    }

    /// What somebody counts, one part after the other.
    fn all(schedule: &Schedule) -> Amount {
        let (mut all, mut next) = (Amount::default(), Some(schedule.beginning()));
        while let Some(place) = next {
            let (amount, rest) = schedule.count(place);
            (all, next) = (all.plus(amount), rest);
        }
        all
    }

    #[test]
    fn a_phone_knows_how_much_will_come() {
        for every in EACH {
            for size in [
                Size::Packets(Random::Fixed(3), Random::Fixed(200)),
                Size::Octets(Random::Uniform { from: 40, to: 9000 }),
                Size::Rate(Random::Fixed(80_000)),
            ] {
                for first in [
                    First::Every,
                    First::Within,
                    First::After(0),
                    First::After(47 * SECOND),
                    First::After(50 * SECOND),
                    First::After(u64::MAX),
                ] {
                    let schedule = schedule(Stream {
                        every,
                        first,
                        uplink: None,
                        downlink: Some(size),
                    });
                    assert_eq!(all(&schedule), walk(&schedule), "{schedule:?}");
                }
            }
        }
        // Bursts at 15, 20, ..., 55 seconds.
        let amount = Amount {
            packets: 27,
            octets: 5400,
        };
        assert_eq!(
            schedule(stream()).count(schedule(stream()).beginning()),
            (amount, None)
        );
        // This would take forever one by one.
        let mut long = schedule(stream());
        long.until = Duration::MAX;
        long.stream.every = Random::Fixed(1);
        let (amount, rest) = long.count(long.beginning());
        assert_eq!((amount.packets, rest), (u64::MAX, None));
    }

    #[test]
    fn a_long_stream_is_counted_in_parts() {
        let every = Random::Uniform {
            from: 1_000_000,
            to: 2_000_000,
        };
        let mut long = schedule(Stream { every, ..stream() });
        long.until = Duration::MAX;
        let (amount, place) = long.count(long.beginning());
        let place = place.unwrap();
        assert_eq!((amount.packets, place.burst), (3 * 1024, 1024));
        // Until exactly there, it is the same as all.
        long.until = place.at + Duration::from_nanos(1);
        assert_eq!(walk(&long), amount);
        long.until = place.at + Duration::from_secs(5);
        assert_eq!(all(&long), walk(&long));
        assert!(all(&long).packets > 3 * 3000);
    }
}
