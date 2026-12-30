//! What the phones of a group send and receive.

use std::collections::BTreeMap;

use rusty_core_codec::stream::{First, Key, Size, Stream};
use rusty_core_types::{PduSessionId, Random, Supi};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Name, Value, chance, file::DEFAULT_SESSION};

/// A kind of device. Each has traffic of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Device {
    /// Mostly receives: about every 20 seconds, at random times, it sends 20 packets of 100
    /// octets and gets 100 of 1358.
    Smartphone,
    /// Rarely sends, and little: about once a minute, at random times, one packet of 100
    /// octets, and gets one of 60.
    Sensor,
    /// Sends video all the time: every second, it sends 100 packets of 1358 octets and gets 5
    /// of 60.
    Camera,
}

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

/// What the hash is made for that decides a number of a phone.
fn purpose(stream: &Name, key: &str) -> String {
    format!("traffic/{stream}/{key}")
}

impl GroupTraffic {
    /// Whether no phone has numbers of its own, so that all can share the same streams.
    #[must_use]
    pub fn is_the_same_for_all(&self) -> bool {
        let mut values = self.streams.values().flat_map(GroupStream::values);
        !values.any(|(_, value)| value.is_drawn_once())
    }

    /// The streams of this phone, with the numbers that it keeps. If a step changes the traffic, it gets
    /// numbers of its own by its name.
    pub fn of_phone<'a>(
        &'a self,
        step: Option<&'a str>,
        seed: u64,
        phone: Supi,
    ) -> impl Iterator<Item = (&'a Name, PduSessionId, Stream)> {
        self.streams.iter().map(move |(name, stream)| {
            let draw = |key: &str, value: &Value| {
                let purpose = purpose(name, key);
                let purpose = step.map_or(purpose.clone(), |step| format!("step/{step}/{purpose}"));
                value.of_phone(&purpose, seed, phone)
            };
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
    pub fn drawn(&self, seed: u64, phone: Supi) -> impl Iterator<Item = (String, u64)> {
        let all = self.streams.iter().flat_map(|(name, stream)| {
            let values = stream.values();
            values.map(move |(key, value)| (purpose(name, &key), value))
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
        let streams = random.then(|| self.of_phone(None, seed, phone));
        let streams = streams.into_iter().flatten().zip(self.streams.values());
        let streams = streams.filter(|(_, stream)| stream.first == FirstBurst::Random);
        let first = streams.map(move |((name, _, stream), _)| {
            let key = Key::new(traffic_key(seed, phone), stream_key(name, None));
            let nanos = stream.wait(key, 0).as_nanos();
            (
                purpose(name, "first"),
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

/// What tells the random numbers of a stream from those of the others, also from those with the same
/// name that another step gives a phone, or none.
#[must_use]
pub fn stream_key(name: &Name, step: Option<&str>) -> u64 {
    // This has nothing to do with chance, so the seed is always the same.
    match step {
        None => chance::bits("stream", 0, name),
        Some(step) => chance::bits(&format!("stream of {step}"), 0, name),
    }
}

impl Device {
    /// What such a device sends if the file does not say it. These are simple examples of our
    /// own, not measurements.
    pub(crate) fn streams(self) -> BTreeMap<Name, GroupStream> {
        const SECOND: u64 = 1_000_000_000;
        // From nothing to twice the average.
        let about = |seconds: u64| {
            let (from, to) = (0, 2 * seconds * SECOND);
            Value::EachTime(Random::Uniform { from, to })
        };
        let (name, every, uplink, downlink) = match self {
            Self::Smartphone => ("app", about(20), (20, 100), (100, 1358)),
            Self::Sensor => ("readings", about(60), (1, 100), (1, 60)),
            Self::Camera => ("video", Value::Fixed(SECOND), (100, 1358), (5, 60)),
        };
        let burst = |(packets, octets)| {
            Some(BurstSize::Packets {
                packets: Value::Fixed(packets),
                octets: Value::Fixed(octets),
            })
        };
        let stream = GroupStream {
            every,
            first: FirstBurst::Every,
            uplink: burst(uplink),
            downlink: burst(downlink),
            session: DEFAULT_SESSION,
        };
        BTreeMap::from([(Name::known(name), stream)])
    }
}
