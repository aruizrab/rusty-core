//! The section `groups` as written.

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_types::{Snssai, Supi};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::{Location, Spanned};

use super::{File, Problems, SliceText, Time, Word, present, without_default, word};
use crate::{Arrival, ArrivalPattern, Group, Name, Subscription};

/// The most phones that all groups can have together. This is our choice: so many can have
/// a data session at once, whatever slices they use.
const MAX_PHONES: u32 = 500_000;

/// Phones that have the same configuration. They are called like the group, followed by a
/// hyphen and their number from 1.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct GroupFile {
    /// How many phones the group has. All groups together have at most 500000.
    #[schemars(with = "u32", range(min = 1, max = MAX_PHONES))]
    count: Spanned<u32>,
    /// Permanent identity of the first phone: "imsi-" and up to 15 digits that start with
    /// the PLMN of the network. Each other phone is one higher than the one before.
    #[schemars(with = "String", regex(pattern = r"^imsi-[0-9]{5,15}$"))]
    first_supi: Spanned<Supi>,
    /// Names of the gNBs that the phones connect to. They take turns: the first phone uses
    /// the first gNB, the second phone the second one, and so on.
    #[schemars(with = "Vec<Name>", length(min = 1), extend("uniqueItems" = true))]
    gnbs: Spanned<Vec<Spanned<Name>>>,
    /// What the core knows about these phones.
    #[serde(default, deserialize_with = "word")]
    subscription: Subscription,
    /// The only slice in the subscription of these phones. If absent, they may use every
    /// slice of the network.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "SliceText", transform = without_default)]
    slice: Option<Spanned<Snssai>>,
    /// When the phones register.
    arrival: ArrivalFile,
    /// How long after its registration each phone opens an IPv4 data session, such as "1s".
    /// If absent, it does not open one.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    open_session_after: Option<Spanned<Time>>,
}

#[derive(Deserialize, JsonSchema)]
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

    fn last_supi(&self) -> Option<Supi> {
        let last = self.count.value.checked_sub(1)?;
        self.first_supi.value.plus(last)
    }

    pub(super) fn into_group(self) -> Group {
        Group {
            count: self.count.value,
            first_supi: self.first_supi.value,
            gnbs: (self.gnbs.value.into_iter()).map(|gnb| gnb.value).collect(),
            subscription: self.subscription,
            slice: self.slice.map(|slice| slice.value),
            arrival: Arrival {
                start: self.arrival.start.value.0,
                pattern: self.arrival.pattern(),
            },
            open_session_after: self.open_session_after.map(|wait| wait.value.0),
        }
    }
}

impl File {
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
        let belongs = |supi| matches!(supi, Supi::Imsi(imsi) if imsi.msin(plmn).is_some());
        if !belongs(supi.value) {
            problems.add(supi.referenced, super::foreign_supi(plmn));
        } else if count.value > 0 && !group.last_supi().is_some_and(belongs) {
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
            |gnb, line| format!("{gnb} is already on line {line}"),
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

        group.arrival.check_keys(problems);
        if !group.ends_before(self.stop.at.0) {
            let message = "the run stops before all of these phones are done".to_owned();
            problems.add(group.arrival.start.referenced, message);
        }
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
                found
                    .entry(place(group))
                    .or_insert((group.at, other.at.line()));
            }
            if furthest
                .as_ref()
                .is_none_or(|before| range.last > before.last)
            {
                furthest = Some(range);
            }
        }
        for (at, line) in found.into_values() {
            let message = format!("this group and line {line} would share a SUPI");
            problems.add(at, message);
        }
    }
}
