//! The section `groups` as written.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use rusty_core_codec::load::{Burst, InvalidBurst};
use rusty_core_types::{Snssai, Supi};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};
use serde_saphyr::{Location, Spanned};

use super::radio::MobilityFile;
use super::{
    File, MAX_REQUESTED_SLICES, Percent, Problems, SliceText, Time, Word, check_requested_slices,
    present, requested_slices, without_default, word,
};
use crate::{
    Arrival, ArrivalPattern, Authentication, Device, Group, GroupTraffic, Name, Subscription,
    Timing, groups::LAST_ANSWERS,
};

/// The most phones that all groups can have together. This is our choice: so many can have
/// a data session at once, whatever slices they use.
const MAX_PHONES: u32 = 500_000;

/// Phones that have the same configuration. They are called like the group, followed by a
/// hyphen and their number from 1.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct GroupFile {
    /// How many phones the group has. All groups together have at most 500000.
    #[schemars(with = "u32", range(min = 1, max = MAX_PHONES))]
    pub(super) count: Spanned<u32>,
    /// Permanent identity of the first phone: "imsi-" and up to 15 digits that start with
    /// the PLMN of the network. Each other phone is one higher than the one before.
    #[schemars(with = "String", regex(pattern = r"^imsi-[0-9]{5,15}$"))]
    first_supi: Spanned<Supi>,
    /// Names of the gNBs that the phones connect to. They take turns: the first phone uses
    /// the first gNB, the second phone the second one, and so on. With `mobility`, each phone
    /// can use all of these gNBs, and takes the one that it hears best.
    #[schemars(with = "Vec<Name>", length(min = 1), extend("uniqueItems" = true))]
    gnbs: Spanned<Vec<Spanned<Name>>>,
    /// What the core knows about these phones.
    #[serde(default, deserialize_with = "word")]
    subscription: Subscription,
    /// How these phones and the core authenticate each other.
    #[serde(default, deserialize_with = "word")]
    authentication: Authentication,
    /// The only slice in the subscription of these phones. If absent, they may use every
    /// slice of the network.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "SliceText", transform = without_default)]
    slice: Option<Spanned<Snssai>>,
    /// The slices that the phones ask for, 1 to 8. They need not be in the subscription or
    /// in the network, to see how the core refuses them. If absent, the core chooses.
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Vec<SliceText>",
        length(min = 1, max = MAX_REQUESTED_SLICES),
        extend("uniqueItems" = true),
        transform = without_default
    )]
    requested_slices: Option<Spanned<Vec<Spanned<Snssai>>>>,
    /// When the phones register.
    arrival: ArrivalFile,
    /// How long after it starts to register each phone opens an IPv4 data session, such as
    /// "1s". More than zero. If it is not registered by then, it opens the session as soon as
    /// it is. If absent, it does not open one.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    open_session_after: Option<Spanned<Time>>,
    /// What kind of device the phones are, which decides their traffic unless `traffic` does.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Device", transform = without_default)]
    device: Option<Spanned<Word<Device>>>,
    /// What each phone sends from when it opens its data session until one second before the
    /// end of the run. If this and `device` are absent, nothing.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "TrafficFile", transform = without_default)]
    traffic: Option<Spanned<TrafficFile>>,
    /// Which share of the phones sends and gets every packet of its traffic, such as "10%".
    /// For the others, one message stands for many packets, which is much faster. It is the
    /// chance of each phone, so the share of a small group can differ. All of them if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Percent", extend("default" = "100%"))]
    real_packets: Option<Spanned<Percent>>,
    /// How the phones move, from when they register on. If absent, they are nowhere, and always
    /// hear their gNB.
    #[serde(default, deserialize_with = "shared")]
    #[schemars(with = "MobilityFile", transform = without_default)]
    pub(super) mobility: Option<Arc<Spanned<MobilityFile>>>,
}

/// A long path is there only once, however often the group is copied.
fn shared<'de, T, D>(deserializer: D) -> Result<Option<Arc<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    T::deserialize(deserializer).map(|value| Some(Arc::new(value)))
}

/// Bursts of packets that a phone sends to a host in the data network, and what it gets
/// back.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TrafficFile {
    /// Time from one burst of a phone to its next, and before its first. An average if
    /// `timing` is `random`.
    #[schemars(with = "Time")]
    every: Spanned<Time>,
    /// How regular the bursts are.
    #[serde(default, deserialize_with = "word")]
    timing: Timing,
    /// What the phone sends in each burst.
    #[schemars(with = "BurstFile")]
    uplink: Spanned<BurstFile>,
    /// What the host sends back for each burst. If absent, nothing.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "BurstFile", transform = without_default)]
    downlink: Option<Spanned<BurstFile>>,
}

/// Packets that are sent at once.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BurstFile {
    /// How many packets.
    #[schemars(range(min = 1, max = Burst::MAX_PACKETS))]
    packets: u16,
    /// Length of each IP packet.
    #[schemars(range(min = Burst::MIN_OCTETS, max = Burst::MAX_OCTETS))]
    octets: u16,
}

impl BurstFile {
    fn burst(&self) -> Result<Burst, InvalidBurst> {
        Burst::new(self.packets, self.octets)
    }
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ArrivalFile {
    /// Virtual time from which the phones register.
    #[schemars(with = "Time")]
    start: Spanned<Time>,
    /// How they are spread from then on.
    #[schemars(with = "PatternWord")]
    pattern: Spanned<Word<PatternWord>>,
    /// Time from one phone to the next. Only for `steady`, which needs it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    every: Option<Spanned<Time>>,
    /// Time in which all phones register. Only for `random`, which needs it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    within: Option<Spanned<Time>>,
}

/// How the arrivals of a group are spread.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "ArrivalPattern")]
enum PatternWord {
    /// All phones at once.
    Together,
    /// One phone after the other, with the time `every` in between.
    Steady,
    /// Each phone at a random time of its own, before the time `within` has passed. That is
    /// also what a Poisson process looks like once the number of arrivals is known.
    Random,
}

impl ArrivalFile {
    /// Reports a time that is missing, or that means nothing with this pattern.
    fn check_keys(&self, problems: &mut Problems) {
        let pattern = self.pattern.value.0;
        for (key, time, owner, name) in [
            ("every", &self.every, PatternWord::Steady, "steady"),
            ("within", &self.within, PatternWord::Random, "random"),
        ] {
            match time {
                None if pattern == owner => problems.add(
                    self.pattern.referenced,
                    format!("the pattern `{name}` needs the key `{key}`"),
                ),
                Some(time) if pattern != owner => problems.add(
                    time.referenced,
                    format!("`{key}` only belongs to the pattern `{name}`"),
                ),
                _ => {}
            }
        }
    }

    fn pattern(&self) -> ArrivalPattern {
        let time = |time: &Option<Spanned<Time>>| {
            time.as_ref().map_or(Duration::ZERO, |found| found.value.0)
        };
        match self.pattern.value.0 {
            PatternWord::Together => ArrivalPattern::Together,
            PatternWord::Steady => ArrivalPattern::Steady(time(&self.every)),
            PatternWord::Random => ArrivalPattern::Random(time(&self.within)),
        }
    }
}

impl GroupFile {
    /// Whether every phone does everything before this time.
    fn ends_before(&self, stop: Duration) -> bool {
        let spread = match self.arrival.pattern() {
            ArrivalPattern::Together => Some(Duration::ZERO),
            ArrivalPattern::Steady(every) => every.checked_mul(self.count.value.saturating_sub(1)),
            // The end itself is not a possible time.
            ArrivalPattern::Random(within) => Some(within.saturating_sub(Duration::from_nanos(1))),
        };
        let wait = self.open_session_after.as_ref();
        let wait = wait.map_or(Duration::ZERO, |wait| wait.value.0);
        spread
            .and_then(|spread| spread.checked_add(self.arrival.start.value.0))
            .and_then(|last| last.checked_add(wait))
            .is_some_and(|last| last < stop)
    }

    pub(super) fn count(&self) -> u64 {
        self.count.value.into()
    }

    /// Other phones like these, which arrive in the same way from time zero on.
    pub(super) fn copy(&self, count: Spanned<u32>, first_supi: Spanned<Supi>) -> Self {
        let mut copy = self.clone();
        copy.arrival.start = Spanned::new(Time(Duration::ZERO), count.referenced, count.defined);
        copy.count = count;
        copy.first_supi = first_supi;
        copy
    }

    pub(super) const fn start_mut(&mut self) -> &mut Spanned<Time> {
        &mut self.arrival.start
    }

    pub(super) fn last_supi(&self) -> Option<Supi> {
        let last = self.count.value.checked_sub(1)?;
        self.first_supi.value.plus(last)
    }

    /// What the phones send. Nothing if the file says something impossible.
    fn traffic(&self) -> Option<GroupTraffic> {
        let of_device = || self.device.as_ref().map(|device| device.value.0.traffic());
        let traffic = match &self.traffic {
            None => of_device()?,
            Some(Spanned { value: written, .. }) => GroupTraffic {
                every: written.every.value.0,
                timing: written.timing,
                uplink: written.uplink.value.burst().ok()?,
                downlink: match &written.downlink {
                    Some(downlink) => Some(downlink.value.burst().ok()?),
                    None => None,
                },
                real_percent: 100,
            },
        };
        let share = self.real_packets.as_ref();
        Some(GroupTraffic {
            real_percent: share.map_or(100, |share| share.value.0),
            ..traffic
        })
    }

    /// Reports what cannot be about data sessions and traffic.
    fn check_traffic(&self, problems: &mut Problems) {
        match &self.open_session_after {
            Some(wait) if wait.value.0.is_zero() => {
                let message = "a phone is not registered yet at the moment that it starts to \
                               register, so this has to be more than zero"
                    .to_owned();
                problems.add(wait.referenced, message);
            }
            Some(_) => {}
            None => {
                let device = self.device.as_ref().map(|device| device.referenced);
                let traffic = self.traffic.as_ref().map(|traffic| traffic.referenced);
                for (key, at) in [("device", device), ("traffic", traffic)] {
                    if let Some(at) = at {
                        let message = format!("`{key}` needs the key `open_session_after`");
                        problems.add(at, message);
                    }
                }
            }
        }
        if let Some(share) = &self.real_packets
            && self.device.is_none()
            && self.traffic.is_none()
        {
            let message = "`real_packets` needs the key `device` or `traffic`".to_owned();
            problems.add(share.referenced, message);
        }
        let Some(traffic) = &self.traffic else { return };
        let TrafficFile {
            every,
            uplink,
            downlink,
            ..
        } = &traffic.value;
        if every.value.0.is_zero() {
            let message = "the time between bursts has to be more than zero".to_owned();
            problems.add(every.referenced, message);
        }
        for burst in std::iter::once(uplink).chain(downlink) {
            if let Err(error) = burst.value.burst() {
                problems.add(burst.referenced, error.to_string());
            }
        }
    }

    pub(super) fn into_group(self) -> Group {
        let traffic = self.traffic();
        Group {
            count: self.count.value,
            first_supi: self.first_supi.value,
            gnbs: (self.gnbs.value.into_iter()).map(|gnb| gnb.value).collect(),
            subscription: self.subscription,
            authentication: self.authentication,
            slice: self.slice.map(|slice| slice.value),
            requested_slices: requested_slices(self.requested_slices),
            arrival: Arrival {
                start: self.arrival.start.value.0,
                pattern: self.arrival.pattern(),
            },
            open_session_after: self.open_session_after.map(|wait| wait.value.0),
            device: self.device.map(|device| device.value.0),
            traffic,
            mobility: (self.mobility).and_then(|mobility| mobility.value.mobility()),
        }
    }
}

impl GroupFile {
    /// How many gNBs its phones can use, with those that are there twice by mistake.
    pub(super) const fn listed_gnbs(&self) -> usize {
        self.gnbs.value.len()
    }

    /// Roughly how often each of its phones turns in this time.
    pub(super) fn turns(&self, during: Duration) -> u64 {
        let mobility = self.mobility.as_ref();
        let mobility = mobility.and_then(|mobility| mobility.value.mobility());
        mobility.map_or(0, |mobility| mobility.turns(during))
    }

    /// How many points its phones pass on their way.
    pub(super) fn points(&self) -> usize {
        let mobility = self.mobility.as_ref();
        mobility.map_or(0, |mobility| mobility.value.points())
    }
}

impl File {
    /// Whether phones can go from one gNB to the other.
    pub(super) fn share_moving_phones(&self, one: &Name, other: &Name) -> bool {
        self.groups.values().any(|group| {
            let has = |name: &Name| group.gnbs.value.iter().any(|gnb| gnb.value == *name);
            group.mobility.is_some() && has(one) && has(other)
        })
    }

    pub(super) fn check_groups(&self, problems: &mut Problems) {
        for (name, group) in &self.groups {
            self.check_group(name, group, problems);
        }
        let mut counts: Vec<_> = self.groups.values().map(|group| &group.count).collect();
        counts.sort_by_key(|count| (count.referenced.line(), count.referenced.column()));
        let mut total = 0_u32;
        for count in counts {
            let before = total;
            total = total.saturating_add(count.value);
            if before <= MAX_PHONES && total > MAX_PHONES {
                let message = format!("all groups together have at most {MAX_PHONES} phones");
                problems.add(count.referenced, message);
            }
        }
        for (name, phone) in &self.phones {
            if let Some(group) = self.group_of(name) {
                problems.add(
                    phone.supi.referenced,
                    format!("a phone in the group {group} is called {name} too"),
                );
            }
        }
        self.check_identities(problems);
    }

    /// The name of the group that has a phone with this name.
    pub(super) fn group_of(&self, phone: &Name) -> Option<Name> {
        let (name, number) = phone.as_phone_of_group()?;
        let group = self.groups.get(&name)?;
        (number <= group.count.value).then_some(name)
    }

    fn check_group(&self, name: &Name, group: &GroupFile, problems: &mut Problems) {
        let count = &group.count;
        if count.value == 0 {
            let message = "a group needs at least one phone".to_owned();
            problems.add(count.referenced, message);
        }
        // A hyphen and the number are added to the name of the group.
        let longest = name.as_str().len() + 1 + count.value.to_string().len();
        if longest > Name::MAX_LENGTH {
            problems.add(
                count.referenced,
                format!(
                    "the names of these phones would have more than {} characters, so the \
                     group needs a shorter one",
                    Name::MAX_LENGTH
                ),
            );
        }

        let plmn = self.network.plmn;
        let supi = &group.first_supi;
        if !self.has_supi(supi.value) {
            problems.add(supi.referenced, super::foreign_supi(plmn));
        } else if count.value > 0 && !group.last_supi().is_some_and(|last| self.has_supi(last)) {
            problems.add(
                supi.referenced,
                format!("network {plmn} has too few identities after this one for all phones"),
            );
        }

        if group.gnbs.value.is_empty() {
            let message = "a group needs at least one gNB".to_owned();
            problems.add(group.gnbs.referenced, message);
        }
        for gnb in &group.gnbs.value {
            if !self.gnbs.contains_key(&gnb.value) {
                problems.add(gnb.referenced, super::no_gnb(&gnb.value));
            }
        }
        let gnbs = group.gnbs.value.iter();
        problems.repeats(
            gnbs.map(|gnb| (gnb.referenced, &gnb.value)).collect(),
            |gnb, place| format!("{gnb} is already {place}"),
        );

        if let Some(slice) = &group.slice {
            let mut slices = self.network.slices.value.iter();
            if !slices.any(|other| other.value == slice.value) {
                problems.add(
                    slice.referenced,
                    format!("the network has no slice {}", slice.value),
                );
            }
        }

        if let Some(requested) = &group.requested_slices {
            check_requested_slices(requested, problems);
        }

        group.arrival.check_keys(problems);
        group.check_traffic(problems);
        let sends = group.device.is_some() || group.traffic.is_some();
        if !group.ends_before(self.stop.at.0) {
            let message = "the run stops before all of these phones are done".to_owned();
            problems.add(group.arrival.start.referenced, message);
        } else if sends && !group.ends_before(self.stop.at.0.saturating_sub(LAST_ANSWERS)) {
            let message = "not all of these phones can send traffic, because that ends one \
                           second before the run"
                .to_owned();
            problems.add(group.arrival.start.referenced, message);
        }
    }

    /// Whether this is an identity of the network.
    pub(super) fn has_supi(&self, supi: Supi) -> bool {
        matches!(supi, Supi::Imsi(imsi) if imsi.msin(self.network.plmn).is_some())
    }

    /// Reports each group that has an identity of another one or of a listed phone.
    /// Listed phones are compared with each other elsewhere.
    fn check_identities(&self, problems: &mut Problems) {
        struct Range {
            first: Supi,
            last: Supi,
            at: Location,
            is_group: bool,
        }
        let phones = self.phones.values().map(|phone| Range {
            first: phone.supi.value,
            last: phone.supi.value,
            at: phone.supi.referenced,
            is_group: false,
        });
        let groups = self.groups.values().filter_map(|group| {
            Some(Range {
                first: group.first_supi.value,
                last: group.last_supi()?,
                at: group.first_supi.referenced,
                is_group: true,
            })
        });
        let mut ranges: Vec<_> = phones.chain(groups).collect();
        ranges.sort_by_key(|range| (range.first, range.at.line(), range.at.column()));
        // The group with the first conflict, so that it is only reported once.
        let mut found = BTreeMap::new();
        let mut furthest: Option<Range> = None;
        for range in ranges {
            if let Some(before) = &furthest
                && range.first <= before.last
                && (range.is_group || before.is_group)
            {
                let place = |range: &Range| (range.at.line(), range.at.column());
                // The one that comes later in the file, unless that is not a group.
                let (group, other) =
                    if range.is_group && (!before.is_group || place(&range) > place(before)) {
                        (&range, before)
                    } else {
                        (before, &range)
                    };
                found.entry(place(group)).or_insert((group.at, other.at));
            }
            if furthest
                .as_ref()
                .is_none_or(|before| range.last > before.last)
            {
                furthest = Some(range);
            }
        }
        for (at, other) in found.into_values() {
            if problems.is_known(at) {
                let message = "a group of the run has this SUPI already".to_owned();
                problems.add(other, message);
            } else if problems.is_known(other) {
                let message = "the run already has a phone with a SUPI of this group".to_owned();
                problems.add(at, message);
            } else {
                let line = problems.line(other);
                let message = format!("this group and line {line} would share a SUPI");
                problems.add(at, message);
            }
        }
    }
}
