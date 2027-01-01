//! What the phones of a group send and receive.

use rusty_core_codec::stream::{First, Key, Size, Stream};
use rusty_core_types::{PduSessionId, Random, Supi, collections::BTreeMap};
use serde::{Deserialize, Serialize};

use crate::{Name, Value, chance};

/// The traffic of a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct GroupTraffic {
    /// What each phone exchanges at the same time, by name.
    pub streams: BTreeMap<Name, GroupStream>,
    /// The chance in percent of each phone to send and get every packet. For the others, one
    /// message stands for each burst.
    pub real_percent: u8,
    /// The server that they exchange it with: one of [`Network::servers`](crate::Network::servers).
    /// The one called `internet` if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<Name>,
}

/// Bursts of packets that a phone sends and gets, such as those of one app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct GroupStream {
    /// Nanoseconds from one burst to the next.
    pub every: Value,
    /// When the first one comes.
    pub first: FirstBurst,
    /// What a phone sends in a burst. If absent, the host begins by itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uplink: Option<BurstSize>,
    /// What the host sends: an answer to `uplink`, or by itself without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downlink: Option<BurstSize>,
    /// The data session that it uses. It runs while the phone has this one.
    pub session: PduSessionId,
}

impl GroupStream {
    /// Of 10,000 phones, how many begin a burst within this time from the start of the stream. With `turns`, the stream
    /// ends with a turn that takes so long on average. It is then rather too many than too few.
    pub(crate) fn begins_within(&self, nanos: u64, turns: Option<u64>) -> u128 {
        // How many turns long a time is, in thousandths. More than that makes no difference.
        let in_turns = |time: u64| {
            turns.map_or(0, |turns| {
                let all = u128::from(time) * 1_000 / u128::from(turns.max(1));
                all.min(1_000_000_000)
            })
        };
        // Turns have a random length from an exponential distribution, so e to the power of -x of them are longer than
        // x times the average. This is a little more, and needs no numbers with a fraction.
        let begins = |start: u64| {
            if start > nanos {
                return 0;
            }
            let start = in_turns(start);
            10_000 * 2_000_000 / (2_000_000 + 2_000 * start + start * start)
        };
        // Of 10,000 starts at a time within `every`, so many are early enough, and the turn goes on until then.
        let share = |every: u64| {
            let early = match u128::from(every) {
                0 => 10_000,
                every => (u128::from(nanos) * 10_000 / every).min(10_000),
            };
            early * 2_000 / (2_000 + in_turns(every.min(nanos)))
        };
        match &self.first {
            FirstBurst::Every => self.every.average_of(begins),
            FirstBurst::After(first) => first.average_of(begins),
            FirstBurst::Random => self.every.average_of(share),
        }
    }
}

/// How long after the start of a stream its first burst comes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirstBurst {
    /// As long as from one burst to the next.
    Every,
    /// Each phone draws a time within that and keeps it.
    Random,
    /// So many nanoseconds.
    After(Value),
}

/// How large the bursts are. All sizes count IP packets with their headers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BurstSize {
    /// So many packets of this length.
    Packets {
        /// How many.
        packets: Value,
        /// The octets of each.
        octets: Value,
    },
    /// So many octets, in as many packets as it needs.
    Size(Value),
    /// What so many bits per second give until the next burst.
    Rate(Value),
}

impl BurstSize {
    /// Its numbers with their keys in the file.
    fn values(&self) -> impl Iterator<Item = (&'static str, &Value)> {
        let (first, second) = match self {
            Self::Packets { packets, octets } => (("packets", packets), Some(("octets", octets))),
            Self::Size(size) => (("size", size), None),
            Self::Rate(rate) => (("rate", rate), None),
        };
        std::iter::once(first).chain(second)
    }

    /// `draw` gets each number with its key.
    fn of_phone(&self, draw: impl Fn(&str, &Value) -> Random) -> Size {
        match self {
            Self::Packets { packets, octets } => {
                Size::Packets(draw("packets", packets), draw("octets", octets))
            }
            Self::Size(size) => Size::Octets(draw("size", size)),
            Self::Rate(rate) => Size::Rate(draw("rate", rate)),
        }
    }
}

impl GroupStream {
    /// Its numbers with their keys in the file.
    fn values(&self) -> impl Iterator<Item = (String, &Value)> {
        let first = match &self.first {
            FirstBurst::After(first) => Some(("first".to_owned(), first)),
            FirstBurst::Every | FirstBurst::Random => None,
        };
        let sizes = [("uplink", &self.uplink), ("downlink", &self.downlink)];
        let sizes = sizes
            .into_iter()
            .filter_map(|(way, size)| Some((way, size.as_ref()?)));
        let sizes = sizes.flat_map(|(way, size)| {
            let values = size.values();
            values.map(move |(key, value)| (format!("{way}/{key}"), value))
        });
        std::iter::once(("every".to_owned(), &self.every))
            .chain(first)
            .chain(sizes)
    }
}

/// What so many bits per second give in so many nanoseconds.
pub(crate) fn octets_until_next(rate: u64, nanos: u64) -> u64 {
    let octets = u128::from(rate) * u128::from(nanos) / 1_000_000_000 / 8;
    u64::try_from(octets).unwrap_or(u64::MAX)
}

/// Where the traffic of a phone is in the file, which decides its numbers.
#[derive(Clone, Copy, Debug)]
pub enum Source<'a> {
    /// The phone always has it by itself.
    Own,
    /// It belongs to the behavior with this name.
    Behavior(&'a str),
    /// The step with this name brings it.
    Step(&'a str),
}

impl Source<'_> {
    /// What the hash is made for that decides a number of a phone, which is the way to it in the file.
    fn purpose(self, stream: &Name, key: &str) -> String {
        match self {
            Self::Own => format!("traffic/{stream}/{key}"),
            Self::Behavior(name) => format!("behaviors/{name}/traffic/{stream}/{key}"),
            Self::Step(name) => format!("step/{name}/traffic/{stream}/{key}"),
        }
    }

    /// What tells the random numbers of a stream from those of the others, also from those with the same
    /// name that a phone has at another time.
    #[must_use]
    pub fn stream_key(self, name: &Name) -> u64 {
        // This has nothing to do with chance, so the seed is always the same.
        match self {
            Self::Own => chance::bits("stream", 0, name),
            Self::Behavior(behavior) => {
                chance::bits(&format!("stream of behavior {behavior}"), 0, name)
            }
            Self::Step(step) => chance::bits(&format!("stream of {step}"), 0, name),
        }
    }
}

impl GroupTraffic {
    /// Whether no phone has numbers of its own, so that all can share the same streams.
    #[must_use]
    pub fn is_the_same_for_all(&self) -> bool {
        let mut values = self.streams.values().flat_map(GroupStream::values);
        !values.any(|(_, value)| value.is_drawn_once())
    }

    /// The streams of this phone, with the numbers that it keeps.
    pub fn of_phone<'a>(
        &'a self,
        source: Source<'a>,
        seed: u64,
        phone: Supi,
    ) -> impl Iterator<Item = (&'a Name, PduSessionId, Stream)> {
        self.streams.iter().map(move |(name, stream)| {
            let draw =
                |key: &str, value: &Value| value.of_phone(&source.purpose(name, key), seed, phone);
            let size = |way: &str, size: &Option<BurstSize>| {
                let size = size.as_ref()?;
                Some(size.of_phone(|key, value| draw(&format!("{way}/{key}"), value)))
            };
            let first = match &stream.first {
                FirstBurst::Every => First::Every,
                FirstBurst::Random => First::Within,
                // Nobody can write a time that is drawn each time here.
                FirstBurst::After(first) => First::After(draw("first", first).average()),
            };
            let sends = Stream {
                every: draw("every", &stream.every),
                first,
                uplink: size("uplink", &stream.uplink),
                downlink: size("downlink", &stream.downlink),
            };
            (name, stream.session, sends)
        })
    }

    /// The numbers that this phone drew once and keeps, by the way to each in the file, such as
    /// `traffic/video/downlink/rate`. Times are in nanoseconds, sizes in octets and rates in bits per
    /// second.
    pub fn drawn<'a>(
        &'a self,
        source: Source<'a>,
        seed: u64,
        phone: Supi,
    ) -> impl Iterator<Item = (String, u64)> + 'a {
        let all = self.streams.iter().flat_map(move |(name, stream)| {
            let values = stream.values();
            values.map(move |(key, value)| (source.purpose(name, &key), value))
        });
        let kept = all.filter(|(_, value)| value.is_drawn_once());
        let kept = kept.map(move |(way, value)| {
            let drawn = value.of_phone(&way, seed, phone).average();
            (way, drawn)
        });
        let random = self
            .streams
            .values()
            .any(|it| it.first == FirstBurst::Random);
        let streams = random.then(|| self.of_phone(source, seed, phone));
        let streams = streams.into_iter().flatten().zip(self.streams.values());
        let streams = streams.filter(|(_, stream)| stream.first == FirstBurst::Random);
        let first = streams.map(move |((name, _, stream), _)| {
            let key = Key::new(traffic_key(seed, phone), source.stream_key(name));
            let nanos = stream.wait(key, 0).as_nanos();
            (
                source.purpose(name, "first"),
                u64::try_from(nanos).unwrap_or(u64::MAX),
            )
        });
        kept.chain(first)
    }
}

/// What decides all random numbers of a phone that are drawn again and again.
#[must_use]
pub fn traffic_key(seed: u64, phone: Supi) -> u64 {
    chance::bits("traffic", seed, &phone)
}
