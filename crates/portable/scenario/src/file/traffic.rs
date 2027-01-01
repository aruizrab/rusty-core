//! What the phones of a group send and receive, as written.

use rusty_core_codec::{
    load::{Burst, InvalidBurst},
    stream::{MAX_STREAMS, Schedule},
};
use rusty_core_types::{Gather as _, PduSessionId, collections::BTreeMap};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, de::Error};
use serde_json::Value as Json;
use serde_saphyr::Location;

use super::drawn::{self, Drawn, FirstFile, PacketCount, PacketLength, Unit, drawn, problem_of};
use super::reactions::{OnFailureFile, reaction};
use super::{
    DEFAULT_SESSION, Problems, Time,
    values::{Rate, Size},
    without_default,
};
use crate::{
    BurstSize, FirstBurst, GroupStream, Name, Reaction, Value,
    traffic::octets_until_next,
    yaml::{Node, WrongAt, Yaml},
};

/// What a phone exchanges at the same time, by name, such as one stream for each app.
#[derive(Clone)]
pub(super) struct TrafficFile {
    /// Those that could be read, and where each is.
    streams: BTreeMap<Name, (Location, GroupStream)>,
    /// How many there are in the file.
    count: usize,
    /// What has no meaning in them.
    pub(super) wrong: Vec<WrongAt>,
}

impl TrafficFile {
    /// How many streams there are in the file.
    pub(super) const fn count(&self) -> usize {
        self.count
    }
}

/// Bursts of packets between a phone and a host in the data network. The phone begins each one with
/// `uplink`, and the host answers with `downlink`. Without `uplink`, the host begins by itself.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the keys in the schema")]
#[schemars(rename = "Stream", deny_unknown_fields)]
pub(super) struct StreamFile {
    /// Time from one burst to the next. `{each_time: {average: 5s}}` makes it random.
    every: Drawn<Time>,
    /// Time from the start of the stream to its first burst. `every` is as long as from one burst to
    /// the next. `random` is a time within that, which each phone draws once.
    #[schemars(default, with = "FirstFile", extend("default" = "every"))]
    first: Option<FirstFile>,
    /// What the phone sends in each burst. If absent, the host begins by itself.
    #[schemars(default, with = "BurstFile", transform = without_default)]
    uplink: Option<BurstFile>,
    /// What the host sends for each burst: an answer to `uplink`, or by itself without it. If
    /// absent, nothing.
    #[schemars(default, with = "BurstFile", transform = without_default)]
    downlink: Option<BurstFile>,
    /// Number of the data session that the stream uses. It runs while the phone has this one, and
    /// starts over with the next.
    #[schemars(default, with = "u8", range(min = 1, max = 15), extend("default" = DEFAULT_SESSION.get()))]
    session: Option<PduSessionId>,
    /// What the app does when the host does not answer. Only with `uplink` and `downlink`, because no other
    /// stream waits for an answer.
    #[schemars(default, with = "OnFailureFile", extend("default" = "patient"))]
    on_failure: Option<OnFailureFile>,
}

/// The packets of a burst, which are sent at once: `packets` and `octets`, or `size`, or `rate`. All of
/// them count IP packets with their headers.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the keys in the schema")]
#[schemars(rename = "Burst", deny_unknown_fields)]
struct BurstFile {
    /// How many packets.
    #[schemars(default, with = "Drawn<PacketCount>", transform = without_default)]
    packets: Option<Drawn<PacketCount>>,
    /// Length of each of these packets.
    #[schemars(default, with = "Drawn<PacketLength>", transform = without_default)]
    octets: Option<Drawn<PacketLength>>,
    /// How much it is in all, such as "500kB". It fills as many packets as it needs.
    #[schemars(default, with = "Drawn<Size>", transform = without_default)]
    size: Option<Drawn<Size>>,
    /// As much as this rate gives until the next burst, such as "4Mbps".
    #[schemars(default, with = "Drawn<Rate>", transform = without_default)]
    rate: Option<Drawn<Rate>>,
}

/// How large a burst is in octets if it has a `size` or a `rate`.
const SIZES: [u64; 2] = [Burst::MIN_OCTETS as u64, Burst::MAX_SIZE];

impl<'de> Deserialize<'de> for TrafficFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::of(Yaml::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

/// What phones send and get from a step on: streams by name as in a group, or `none`.
#[derive(Clone, JsonSchema)]
#[schemars(untagged, rename = "NewTraffic")]
pub(super) enum NewTrafficFile {
    /// Nothing.
    #[schemars(with = "String", extend("const" = "none"))]
    None,
    /// These, by name.
    Streams(
        #[schemars(
            with = "crate::file::SchemaMap<Name, StreamFile>",
            extend("minProperties" = 1, "maxProperties" = MAX_STREAMS)
        )]
        TrafficFile,
    ),
}

impl<'de> Deserialize<'de> for NewTrafficFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Yaml::deserialize(deserializer)? {
            Yaml::Plain(Json::String(word)) if word == "none" => Ok(Self::None),
            written @ Yaml::Map(_) => {
                let streams = TrafficFile::of(written);
                streams.map(Self::Streams).map_err(D::Error::custom)
            }
            _ => Err(D::Error::custom(
                "`traffic` is `none`, or holds streams by their names",
            )),
        }
    }
}

impl NewTrafficFile {
    /// Nothing if it is `none`.
    pub(super) const fn streams(&self) -> Option<&TrafficFile> {
        match self {
            Self::None => None,
            Self::Streams(streams) => Some(streams),
        }
    }
}

impl TrafficFile {
    pub(super) fn of(written: Yaml) -> Result<Self, &'static str> {
        let Yaml::Map(written) = written else {
            return Err("`traffic` holds streams by their names");
        };
        // Older files have the keys of a single stream here. What to write instead is said if this fails.
        let mut all = written.iter();
        if !all.all(|(_, stream)| matches!(stream.value, Yaml::Map(_))) {
            return Err("each stream in `traffic` is a map with keys such as `every` and `uplink`");
        }
        let mut found = Self {
            streams: BTreeMap::new(),
            count: written.len(),
            wrong: Vec::new(),
        };
        for (name, stream) in written {
            let read = match Name::try_from(name.name().to_owned()) {
                Ok(name) => found.read(&stream).map(|read| (name, read)),
                Err(error) => stream.wrong(error),
            };
            match read {
                Ok((name, read)) => {
                    found.streams.insert(name, (stream.referenced, read));
                }
                Err(wrong) => found.wrong.push(wrong),
            }
        }
        Ok(found)
    }
}

impl TrafficFile {
    /// The streams that could be read.
    pub(super) fn each(&self) -> impl Iterator<Item = (&Name, &GroupStream)> {
        self.streams
            .iter()
            .map(|(name, (_, stream))| (name, stream))
    }

    fn report(&mut self, at: &Node, message: Option<String>) {
        let wrong = message.map(|message| (at.referenced, message));
        self.wrong.extend(wrong);
    }

    /// Reads a [`StreamFile`]. The first thing that has no meaning ends it.
    fn read(&mut self, from: &Node) -> Result<GroupStream, WrongAt> {
        let names = [
            "every",
            "first",
            "uplink",
            "downlink",
            "session",
            "on_failure",
        ];
        let [time, first, uplink, downlink, session, on_failure] = from.keys(names)?;
        let Some(time) = time else {
            return from.wrong("a stream needs the key `every`");
        };
        let every = drawn(time, drawn::time)?;
        let message = if let Some(message) = problem_of(&every) {
            Some(message)
        } else if every.least_average() == 0 {
            Some("the time between bursts has to be more than zero".to_owned())
        } else if uplink.is_none() && !Schedule::allows(every.most_often()) {
            let message =
                "a host begins a burst at most every `1ms`, on average and as the `median`";
            Some(message.to_owned())
        } else {
            None
        };
        self.report(time, message);
        let first = match first {
            None => FirstBurst::Every,
            Some(written) => {
                let first = drawn::first(written)?;
                let message = match &first {
                    FirstBurst::After(Value::EachTime(_)) => {
                        Some("there is only one first burst, so leave out `each_time`".to_owned())
                    }
                    FirstBurst::After(first) => problem_of(first),
                    FirstBurst::Every | FirstBurst::Random => None,
                };
                self.report(written, message);
                first
            }
        };
        if uplink.is_none() && downlink.is_none() {
            let message = "a stream needs `uplink` or `downlink`".to_owned();
            self.report(from, Some(message));
        }
        let waits = uplink.is_some() && downlink.is_some();
        if let Some(on_failure) = on_failure.filter(|_| !waits) {
            let message = "only a stream with `uplink` and `downlink` waits for an answer, so leave out `on_failure`";
            self.report(on_failure, Some(message.to_owned()));
        }
        let on_failure = on_failure.map_or(Ok(Reaction::PATIENT), reaction)?;
        let mut burst = |from: Option<&Node>| {
            let burst = from.map(|from| self.burst(from, &every));
            burst.transpose()
        };
        let (uplink, downlink) = (burst(uplink)?, burst(downlink)?);
        Ok(GroupStream {
            uplink,
            downlink,
            session: session.map_or(Ok(DEFAULT_SESSION), read_session)?,
            every,
            first,
            on_failure: waits.then_some(on_failure),
        })
    }

    /// Reads a [`BurstFile`] of a stream with this time between two bursts.
    fn burst(&mut self, from: &Node, every: &Value) -> Result<BurstSize, WrongAt> {
        let count = [1, u64::from(Burst::MAX_PACKETS)];
        let length = [Burst::MIN_OCTETS, Burst::MAX_OCTETS].map(u64::from);
        let [least, most] = SIZES;
        Ok(match from.keys(["packets", "octets", "size", "rate"])? {
            [Some(packets), Some(octets), None, None] => {
                let message = || InvalidBurst.to_string();
                BurstSize::Packets {
                    packets: self.within(packets, drawn::whole_number, count, message)?,
                    octets: self.within(octets, drawn::whole_number, length, message)?,
                }
            }
            [None, None, Some(size), None] => {
                let message = || format!("a burst has {least} to {most} octets");
                BurstSize::Size(self.within(size, drawn::size, SIZES, message)?)
            }
            [None, None, None, Some(rate)] => {
                let of_rate = drawn(rate, drawn::rate)?;
                self.report(rate, problem_of_rate(&of_rate, every));
                BurstSize::Rate(of_rate)
            }
            _ => {
                return from
                    .wrong("a burst has either `packets` and `octets`, or `size`, or `rate`");
            }
        })
    }

    /// Reads a value, and reports one that cannot be or that is not within the limits.
    fn within(
        &mut self,
        from: &Node,
        unit: Unit,
        [lowest, highest]: [u64; 2],
        message: impl Fn() -> String,
    ) -> Result<Value, WrongAt> {
        let value = drawn(from, unit)?;
        let (least, most) = value.extremes();
        let most = value.limit().unwrap_or(most);
        let is_outside = least < lowest || most > highest;
        let message = problem_of(&value).or_else(|| is_outside.then(message));
        self.report(from, message);
        Ok(value)
    }
}

fn read_session(from: &Node) -> Result<PduSessionId, WrongAt> {
    let number = match &from.value {
        Yaml::Plain(Json::Number(number)) => number.as_u64(),
        _ => None,
    };
    let session = number.and_then(|number| PduSessionId::new(u8::try_from(number).ok()?).ok());
    match session {
        Some(session) => Ok(session),
        None => from.wrong("the number of a data session is from 1 to 15"),
    }
}

/// Why a stream cannot have this rate, if it has a burst so often.
fn problem_of_rate(rate: &Value, every: &Value) -> Option<String> {
    if let Some(message) = problem_of(rate) {
        return Some(message);
    }
    if problem_of(every).is_some() {
        return None;
    }
    let [least, most] = SIZES;
    // One that comes soon by chance may be too small.
    let lowest = octets_until_next(rate.least_average(), every.least_average());
    let highest = octets_until_next(rate.extremes().1, every.extremes().1);
    let wrong = if lowest < least {
        lowest
    } else if highest > most {
        highest
    } else {
        return None;
    };
    Some(format!(
        "this rate can give {wrong} octets until the next burst, but a burst has {least} to {most}"
    ))
}

/// Reports what cannot be, whatever else is in the file.
pub(super) fn check((at, traffic): (Location, &TrafficFile), problems: &mut Problems) {
    if !(1..=MAX_STREAMS).contains(&traffic.count) {
        let message = format!("`traffic` holds 1 to {MAX_STREAMS} streams");
        problems.add(at, message);
    }
    for (at, message) in &traffic.wrong {
        problems.add(*at, message.clone());
    }
}

/// What it says, except what has no meaning.
pub(super) fn streams(traffic: &TrafficFile) -> BTreeMap<Name, GroupStream> {
    let each = traffic.streams.iter();
    each.map(|(name, (_, stream))| (name.clone(), stream.clone()))
        .gather()
}

/// Which data session each stream uses, with its place.
pub(super) fn sessions(traffic: &TrafficFile) -> impl Iterator<Item = (Location, PduSessionId)> {
    let each = traffic.streams.values();
    each.map(|(at, stream)| (*at, stream.session))
}
