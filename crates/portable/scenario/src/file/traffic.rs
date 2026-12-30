//! What the phones of a group send and receive, as written.

use std::collections::BTreeMap;

use rusty_core_codec::{
    load::{Burst, InvalidBurst},
    stream::{MAX_STREAMS, Schedule},
};
use rusty_core_types::PduSessionId;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Location;

use super::drawn::{Drawn, FirstFile, PacketCount, PacketLength, SizeText, problem_of};
use super::{DEFAULT_SESSION, Problems, Time, present, values::Rate, without_default};
use crate::{
    BurstSize, FirstBurst, GroupStream, Name, Value, spanned::Spanned, traffic::octets_until_next,
};

/// What a phone exchanges at the same time, by name, such as one stream for each app.
pub(super) type TrafficFile = BTreeMap<Name, Spanned<StreamFile>>;

/// Bursts of packets between a phone and a host in the data network. The phone begins each one with
/// `uplink`, and the host answers with `downlink`. Without `uplink`, the host begins by itself.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Stream")]
pub(super) struct StreamFile {
    /// Time from one burst to the next. `{each_time: {average: 5s}}` makes it random.
    #[schemars(with = "Drawn<Time>")]
    every: Spanned<Drawn<Time>>,
    /// Time from the start of the stream to its first burst. `random` is a time within one `every`,
    /// which each phone draws once. If absent, one `every`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "FirstFile", transform = without_default)]
    first: Option<Spanned<FirstFile>>,
    /// What the phone sends in each burst. If absent, the host begins by itself.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "BurstFile", transform = without_default)]
    uplink: Option<Spanned<BurstFile>>,
    /// What the host sends for each burst: an answer to `uplink`, or by itself without it. If
    /// absent, nothing.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "BurstFile", transform = without_default)]
    downlink: Option<Spanned<BurstFile>>,
    /// Number of the data session that the stream uses. It runs while the phone has this one, and
    /// starts over with the next.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u8", range(min = 1, max = 15), extend("default" = DEFAULT_SESSION.get()))]
    session: Option<PduSessionId>,
}

/// The packets of a burst, which are sent at once: `packets` and `octets`, or `size`, or `rate`. All of
/// them count IP packets with their headers.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Burst")]
struct BurstFile {
    /// How many packets.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Drawn<PacketCount>", transform = without_default)]
    packets: Option<Spanned<Drawn<PacketCount>>>,
    /// Length of each of these packets.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Drawn<PacketLength>", transform = without_default)]
    octets: Option<Spanned<Drawn<PacketLength>>>,
    /// How much it is in all, such as "500kB". It fills as many packets as it needs.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Drawn<SizeText>", transform = without_default)]
    size: Option<Spanned<Drawn<SizeText>>>,
    /// As much as this rate gives until the next burst, such as "4Mbps".
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Drawn<Rate>", transform = without_default)]
    rate: Option<Spanned<Drawn<Rate>>>,
}

/// How large a burst is in octets if it has a `size` or a `rate`.
const SIZES: [u64; 2] = [Burst::MIN_OCTETS as u64, Burst::MAX_SIZE];

impl BurstFile {
    /// `None` if the keys do not fit together.
    fn size(&self) -> Option<BurstSize> {
        match self {
            Self {
                packets: Some(packets),
                octets: Some(octets),
                size: None,
                rate: None,
            } => Some(BurstSize::Packets {
                packets: packets.value.value.clone(),
                octets: octets.value.value.clone(),
            }),
            Self {
                size: Some(size),
                packets: None,
                octets: None,
                rate: None,
            } => Some(BurstSize::Size(size.value.value.clone())),
            Self {
                rate: Some(rate),
                packets: None,
                octets: None,
                size: None,
            } => Some(BurstSize::Rate(rate.value.value.clone())),
            _ => None,
        }
    }

    fn check(burst: &Spanned<Self>, every: &Value, problems: &mut Problems) {
        if burst.value.size().is_none() {
            let message = "a burst has either `packets` and `octets`, or `size`, or `rate`";
            return problems.add(burst.referenced, message.to_owned());
        }
        let Self {
            packets,
            octets,
            size,
            rate,
        } = &burst.value;
        let count = [1, u64::from(Burst::MAX_PACKETS)];
        let length = [Burst::MIN_OCTETS, Burst::MAX_OCTETS].map(u64::from);
        let [least, most] = SIZES;
        if let Some(packets) = packets {
            let message = || InvalidBurst.to_string();
            check_value(packets, count, message, problems);
        }
        if let Some(octets) = octets {
            check_value(octets, length, || InvalidBurst.to_string(), problems);
        }
        if let Some(size) = size {
            let message = || format!("a burst has {least} to {most} octets");
            check_value(size, SIZES, message, problems);
        }
        let Some(rate) = rate else { return };
        let of_rate = &rate.value.value;
        if let Some(message) = problem_of(of_rate) {
            return problems.add(rate.referenced, message);
        }
        if problem_of(every).is_some() {
            return;
        }
        // One that comes soon by chance may be too small.
        let lowest = octets_until_next(of_rate.least_average(), every.least_average());
        let highest = octets_until_next(of_rate.extremes().1, every.extremes().1);
        let wrong = if lowest < least {
            lowest
        } else if highest > most {
            highest
        } else {
            return;
        };
        let message = format!(
            "this rate can give {wrong} octets until the next burst, but a burst has {least} to {most}"
        );
        problems.add(rate.referenced, message);
    }
}

/// Reports a value that cannot be or that is not within the limits.
fn check_value<T>(
    found: &Spanned<Drawn<T>>,
    [from, to]: [u64; 2],
    message: impl Fn() -> String,
    problems: &mut Problems,
) {
    let value = &found.value.value;
    let (least, most) = value.extremes();
    let message = problem_of(value).or_else(|| (least < from || most > to).then(message));
    if let Some(message) = message {
        problems.add(found.referenced, message);
    }
}

impl StreamFile {
    fn session(&self) -> PduSessionId {
        self.session.unwrap_or(DEFAULT_SESSION)
    }

    /// `None` if a burst says something impossible.
    fn stream(&self) -> Option<GroupStream> {
        let size = |burst: &Option<Spanned<BurstFile>>| match burst {
            None => Some(None),
            Some(burst) => burst.value.size().map(Some),
        };
        Some(GroupStream {
            every: self.every.value.value.clone(),
            first: match self.first.as_ref().map(|first| &first.value) {
                None => FirstBurst::Every,
                Some(FirstFile::Random) => FirstBurst::Random,
                Some(FirstFile::After(value)) => FirstBurst::After(value.clone()),
            },
            uplink: size(&self.uplink)?,
            downlink: size(&self.downlink)?,
            session: self.session(),
        })
    }

    fn check(&self, at: Location, problems: &mut Problems) {
        let every = &self.every.value.value;
        let is_random = matches!(every, Value::EachTime(_));
        let message = if let Some(message) = problem_of(every) {
            Some(message)
        } else if every.least_average() == 0 || (!is_random && every.extremes().0 == 0) {
            Some("the time between bursts has to be more than zero".to_owned())
        } else if self.uplink.is_none() && u128::from(every.least_average()) < MIN_EVERY {
            Some("a host begins a burst at most every `1ms`".to_owned())
        } else {
            None
        };
        if let Some(message) = message {
            problems.add(self.every.referenced, message);
        }
        if let Some(Spanned {
            value: FirstFile::After(first),
            referenced,
            ..
        }) = &self.first
        {
            let message = if matches!(first, Value::EachTime(_)) {
                Some("there is only one first burst, so leave out `each_time`".to_owned())
            } else {
                problem_of(first)
            };
            if let Some(message) = message {
                problems.add(*referenced, message);
            }
        }
        if self.uplink.is_none() && self.downlink.is_none() {
            let message = "a stream needs `uplink` or `downlink`".to_owned();
            problems.add(at, message);
        }
        for burst in self.uplink.iter().chain(&self.downlink) {
            BurstFile::check(burst, every, problems);
        }
    }
}

/// The least average time between bursts of a host, in nanoseconds.
const MIN_EVERY: u128 = Schedule::MIN_EVERY.as_nanos();

/// Reports what cannot be, whatever else is in the file.
pub(super) fn check(traffic: &Spanned<TrafficFile>, problems: &mut Problems) {
    let count = traffic.value.len();
    if !(1..=MAX_STREAMS).contains(&count) {
        let message = format!("`traffic` holds 1 to {MAX_STREAMS} streams");
        problems.add(traffic.referenced, message);
    }
    for stream in traffic.value.values() {
        stream.value.check(stream.referenced, problems);
    }
}

/// `None` if a stream says something impossible.
pub(super) fn streams(traffic: &TrafficFile) -> Option<BTreeMap<Name, GroupStream>> {
    let each = traffic.iter();
    each.map(|(name, stream)| Some((name.clone(), stream.value.stream()?)))
        .collect()
}

/// Which data session each stream uses, with its place.
pub(super) fn sessions(traffic: &TrafficFile) -> impl Iterator<Item = (Location, PduSessionId)> {
    let each = traffic.values();
    each.map(|stream| (stream.referenced, stream.value.session()))
}
