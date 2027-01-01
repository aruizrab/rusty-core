//! The section `groups` as written.

use std::sync::Arc;
use std::time::Duration;

use rusty_core_codec::stream::MAX_STREAMS;
use rusty_core_types::{
    Snssai, Supi,
    collections::{BTreeMap, BTreeSet},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Location;

use super::contracts::into_mix;
use super::habits::{BehaviorFile, BehaviorsFile, HabitsFile, MAX_BEHAVIORS, MAX_PARTS, PartFile};
use super::profiles::{
    MixFile, Part, PortionFile, ProfileFile, Profiles, with_profile_keys, without_traffic,
};
use super::radio::{AreaFile, MobilityFile, Place, Points, PositionFile};
use super::timeline::ActionWord;
use super::traffic::{StreamFile, TrafficFile};
use super::user_plane::Gnbs;
use super::{
    DEFAULT_SESSION, File, MAX_REQUESTED_SLICES, Percent, Problems, SliceText, Time, Word, present,
    without_default,
};
use crate::{
    Authentication, Group, Name, ProfileName, Subscription, faults::DATA_NETWORK, spanned::Spanned,
};

/// The most phones that all groups can have together. This is our choice: so many can have
/// a data session at once, whatever slices they use, if the slices times the UPFs are at most 16.
const MAX_PHONES: u32 = 500_000;

with_profile_keys! {
    /// Phones that belong together. They are called like the group, followed by a
    /// hyphen and their number from 1.
    #[derive(Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    #[schemars(rename = "GroupFile")]
    pub(super) struct WrittenGroup {
        /// How many phones the group has. All groups together have at most 500000.
        #[schemars(with = "u32", range(min = 1, max = MAX_PHONES))]
        count: Spanned<u32>,
        /// Permanent identity of the first phone: "imsi-" and up to 15 digits that start with
        /// the PLMN of the network. Each other phone is one higher than the one before.
        #[schemars(with = "String", regex(pattern = r"^imsi-[0-9]{5,15}$"))]
        first_supi: Spanned<Supi>,
        /// Names of the gNBs that the phones connect to. They take turns: the first phone uses
        /// the first gNB, the second phone the second one, and so on. With `area` or `points`, each
        /// phone can use all of these gNBs, and takes the one that it hears best.
        #[schemars(with = "Vec<Name>", length(min = 1), extend("uniqueItems" = true))]
        gnbs: Spanned<Vec<Spanned<Name>>>,
        /// Where phones are that stay at a place or move at random. If this and `points` are absent, all
        /// phones of the group always hear their gNB. Needs the section `radio`.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "AreaFile", transform = without_default)]
        area: Option<Spanned<AreaFile>>,
        /// The places that phones with the model `path` pass. Needs the section `radio`.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "Vec<PositionFile>", length(min = 2), transform = without_default)]
        points: Option<Points>,
        /// Which share of the phones can use two gNBs at once (TS 37.340 §4.1.3.3), such as "30%". It is the
        /// chance of each phone, so the share of a small group can differ. None if absent. Only
        /// for phones with `area` or `points` that can use at least two gNBs. `radio.second_gnb` says when
        /// they do it.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "Percent", extend("default" = "0%"))]
        two_gnbs: Option<Spanned<Percent>>,
        /// Which share of the phones sends and gets every packet of its traffic, such as "10%".
        /// For the others, one message stands for many packets, which is much faster. It is the
        /// chance of each phone, so the share of a small group can differ. All of them if absent.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "Percent", extend("default" = "100%"))]
        real_packets: Option<Spanned<Percent>>,
        /// The profiles of the phones, from the section `profiles`. A group without this key can have
        /// the keys of a profile itself.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "MixFile", transform = without_default)]
        profile: Option<Spanned<MixFile>>,
    }
}

/// A group of phones.
#[derive(Clone, Deserialize)]
#[serde(from = "WrittenGroup")]
pub(super) struct GroupFile {
    pub(super) count: Spanned<u32>,
    pub(super) first_supi: Spanned<Supi>,
    pub(super) gnbs: Spanned<Vec<Spanned<Name>>>,
    area: Option<Spanned<AreaFile>>,
    /// A long path is there only once, however often the group is copied.
    points: Option<Arc<Points>>,
    pub(super) two_gnbs: Option<Spanned<Percent>>,
    pub(super) real_packets: Option<Spanned<Percent>>,
    pub(super) profile: Option<Spanned<MixFile>>,
    /// How many phones get each profile of this mix. Many steps need it.
    pub(super) parts: Vec<Part>,
    /// The keys of a profile that it has itself.
    pub(super) own: ProfileFile,
    /// Which text brought it into the run: 0 for the scenario itself.
    pub(super) added_at: u64,
    /// Whether this is no group, but one phone of the section `phones`.
    pub(super) is_listed: bool,
    /// Whether it has the key `gnb`, so that no group of gNBs can be there.
    pub(super) has_one_gnb: bool,
    /// Whether `area` is the `position` of this phone.
    pub(super) has_position: bool,
}

/// A phone of the section `phones`, as far as it is like a group.
pub(super) struct Listed {
    pub(super) supi: Spanned<Supi>,
    pub(super) gnbs: Spanned<Vec<Spanned<Name>>>,
    pub(super) area: Option<Spanned<AreaFile>>,
    /// Whether it has the key `gnb`, so that no group of gNBs can be there.
    pub(super) has_one_gnb: bool,
    pub(super) has_position: bool,
    pub(super) points: Option<Points>,
    pub(super) two_gnbs: Option<Spanned<bool>>,
    pub(super) profile: Option<Spanned<ProfileName>>,
    pub(super) own: ProfileFile,
}

fn parts(mix: Option<&Spanned<MixFile>>, count: u32) -> Vec<Part> {
    mix.map_or_default(|mix| mix.value.parts(mix.referenced, count))
}

impl From<WrittenGroup> for GroupFile {
    fn from(group: WrittenGroup) -> Self {
        let parts = parts(group.profile.as_ref(), group.count.value);
        Self {
            count: group.count,
            first_supi: group.first_supi,
            gnbs: group.gnbs,
            area: group.area,
            points: group.points.map(Arc::new),
            two_gnbs: group.two_gnbs,
            real_packets: group.real_packets,
            profile: group.profile,
            parts,
            own: ProfileFile {
                subscription: group.subscription,
                authentication: group.authentication,
                slice: group.slice,
                requested_slices: group.requested_slices,
                open_session_after: group.open_session_after,
                traffic: group.traffic,
                behaviors: group.behaviors,
                habits: group.habits,
                early_or_late: group.early_or_late,
                server: group.server,
                contract: group.contract,
                mobility: group.mobility,
                ..ProfileFile::default()
            },
            added_at: 0,
            is_listed: false,
            has_one_gnb: false,
            has_position: false,
        }
    }
}

impl GroupFile {
    pub(super) fn listed(phone: Listed) -> Self {
        let count = Spanned::new(1, phone.supi.referenced);
        let profile = phone.profile;
        let profile = profile.map(|name| Spanned::new(MixFile::One(name.value), name.referenced));
        let two_gnbs = phone.two_gnbs.map(|it| {
            let percent = if it.value { 100 } else { 0 };
            Spanned::new(Percent(percent), it.referenced)
        });
        Self {
            parts: parts(profile.as_ref(), count.value),
            count,
            first_supi: phone.supi,
            gnbs: phone.gnbs,
            area: phone.area,
            points: phone.points.map(Arc::new),
            two_gnbs,
            real_packets: None,
            profile,
            own: phone.own,
            added_at: 0,
            is_listed: true,
            has_one_gnb: phone.has_one_gnb,
            has_position: phone.has_position,
        }
    }

    /// What to call this in a message.
    pub(super) const fn kind(&self) -> &'static str {
        if self.is_listed { "phone" } else { "group" }
    }

    /// Other phones like these.
    pub(super) fn copy(&self, count: Spanned<u32>, first_supi: Spanned<Supi>) -> Self {
        let mut copy = self.clone();
        copy.parts = parts(copy.profile.as_ref(), count.value);
        copy.count = count;
        copy.first_supi = first_supi;
        copy
    }

    pub(super) fn last_supi(&self) -> Option<Supi> {
        let last = self.count.value.checked_sub(1)?;
        self.first_supi.value.plus(last)
    }

    pub(super) fn into_group(self, profiles: &Profiles) -> Group {
        let gnbs = self.gnbs.value.iter();
        let gnbs = gnbs.map(|gnb| gnb.value.clone()).collect();
        let (count, first_supi) = (self.count.value, self.first_supi.value);
        let contract = into_mix(self.own.contract.as_ref());
        let (added_at, is_listed) = (self.added_at, self.is_listed);
        let two_gnbs_percent = self.two_gnbs.as_ref().map_or(0, |share| share.value.0);
        let portions = self.into_portions(profiles);
        let mut own = portions.iter().map(|portion| &portion.profile);
        let shares = own.any(|profile| profile.contract.is_some());
        Group {
            count,
            first_supi,
            gnbs,
            contract,
            added_at: if shares { added_at } else { 0 },
            is_listed,
            portions,
            two_gnbs_percent,
        }
    }

    /// Where its phones are, if they are somewhere.
    pub(super) fn place(&self) -> Option<Place<'_>> {
        let (area, points) = (self.area.as_ref(), self.points.as_deref());
        (area.is_some() || points.is_some()).then_some(Place { area, points })
    }

    /// Whether its phones may use this gNB.
    pub(super) fn uses(&self, name: &Name) -> bool {
        self.gnbs.value.iter().any(|gnb| gnb.value == *name)
    }

    /// The gNBs that its phones use, or the one with this number.
    pub(super) fn used_gnbs(&self, number: Option<u32>) -> Gnbs<'_> {
        let gnbs = &self.gnbs.value;
        let all = || gnbs.iter().map(|gnb| &gnb.value).collect();
        if self.place().is_some() {
            return Gnbs::Any(all());
        }
        // They take turns.
        let position = number.and_then(|number| usize::try_from(number.checked_sub(1)?).ok());
        let position = position.and_then(|position| position.checked_rem(gnbs.len()));
        Gnbs::Each(match position {
            Some(position) => gnbs
                .get(position)
                .map(|gnb| &gnb.value)
                .into_iter()
                .collect(),
            None => all(),
        })
    }

    /// Roughly how often one of its phones turns in this time, if it moves as these keys say.
    pub(super) fn turns(&self, keys: &ProfileFile, during: Duration) -> u64 {
        let mobility = self.place().and_then(|place| keys.mobility(place));
        mobility.map_or(0, |mobility| mobility.turns(during))
    }

    /// How many points its phones pass on their way.
    pub(super) fn points(&self) -> usize {
        (self.points.as_ref()).map_or(0, |points| points.value.len())
    }
}

impl File {
    pub(super) fn check_groups(&self, problems: &mut Problems) {
        for (name, group) in &self.groups {
            self.check_group(name, group, problems);
        }
        self.check_second_gnbs(problems);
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
        let phones = self.phones.iter().map(|(name, phone)| (name, &phone.supi));
        let others = self.groups.iter().filter(|(_, group)| group.is_listed);
        for (name, supi) in phones.chain(others.map(|(name, phone)| (name, &phone.first_supi))) {
            if let Some(group) = self.group_of(name) {
                problems.add(
                    supi.referenced,
                    format!("a phone in the group {group} is called {name} too"),
                );
            }
        }
        self.check_identities(problems);
    }

    /// Whether the section `phones` has a phone with this name.
    pub(super) fn is_listed(&self, name: &Name) -> bool {
        let is_listed = |group: &GroupFile| group.is_listed;
        self.phones.contains_key(name) || self.groups.get(name).is_some_and(is_listed)
    }

    /// Whether there is a group with this name, and not only a phone.
    pub(super) fn is_group(&self, name: &Name) -> bool {
        self.groups.get(name).is_some_and(|group| !group.is_listed)
    }

    /// The name of the group that has a phone with this name.
    pub(super) fn group_of(&self, phone: &Name) -> Option<Name> {
        let (name, number) = phone.as_phone_of_group()?;
        let group = self.groups.get(&name)?;
        (!group.is_listed && number <= group.count.value).then_some(name)
    }

    fn check_group(&self, name: &Name, group: &GroupFile, problems: &mut Problems) {
        let count = &group.count;
        if count.value == 0 {
            let message = "a group needs at least one phone".to_owned();
            problems.add(count.referenced, message);
        }
        // A hyphen and the number are added to the name of the group.
        let longest = name.as_str().len() + 1 + count.value.to_string().len();
        if !group.is_listed && longest > Name::MAX_LENGTH {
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
            let message = format!("a {} needs at least one gNB", group.kind());
            problems.add(group.gnbs.referenced, message);
        }
        if group.is_listed && group.gnbs.value.len() > 1 && group.place().is_none() {
            let message = "a phone can use several gNBs only if it has a place, so add `position`, \
                           `area` or `points`";
            problems.add(group.gnbs.referenced, message.to_owned());
        }
        for gnb in &group.gnbs.value {
            if !self.gnbs.contains_key(&gnb.value) {
                problems.add(gnb.referenced, self.no_gnb(&gnb.value));
            }
        }
        let gnbs = group.gnbs.value.iter();
        problems.repeats(
            gnbs.map(|gnb| (gnb.referenced, &gnb.value)).collect(),
            |gnb, place| format!("{gnb} is already {place}"),
        );

        self.check_subscriber(&group.own, problems);
        if group.profile.is_none() {
            // Otherwise the other keys are in the wrong place, whatever they say.
            group.own.check_behavior(problems);
        }
        group.check_mix(&self.profiles, problems);
        self.check_contract_of_group(group, problems);
        self.check_place(group, problems);
        self.check_server(group, problems);
    }

    /// Reports phones that send traffic to a server to which there is no way, and keys about traffic
    /// if there is none.
    fn check_server(&self, group: &GroupFile, problems: &mut Problems) {
        let portions = group.portions(&self.profiles);
        let mut sending = portions
            .iter()
            .filter(|portion| portion.keys.sends())
            .peekable();
        if sending.peek().is_none() && !portions.is_empty() {
            let share = group.real_packets.as_ref().map(|share| share.referenced);
            let server = group.own.server.as_ref().map(|server| server.referenced);
            for (key, at) in [("real_packets", share), ("server", server)] {
                let Some(at) = at else { continue };
                let whose = group.profile.as_ref().map(|_| group.kind());
                problems.add(at, without_traffic(key, whose));
            }
        }
        self.check_sessions(&portions, problems);
        let gnbs = group.used_gnbs(None);
        for portion in sending.filter(|portion| portion.count > 0) {
            let server = portion.server();
            let sends = portion.keys.traffic_place();
            let at = match (portion.name, &group.own.server) {
                (_, Some(server)) => server.referenced,
                // Other groups with this profile may have a way.
                (Some(_), None) => portion.at,
                (None, None) => sends.unwrap_or(portion.at),
            };
            let server = server.map_or(DATA_NETWORK, |server| server.value.as_str());
            if !self.is_server(server) {
                // This has been reported already.
                continue;
            }
            if let Some(message) = self.why_no_server(server, &gnbs, portion.only_slice()) {
                problems.add(at, message);
            }
        }
    }

    /// Reports phones whose traffic uses a data session that nobody opens.
    fn check_sessions(&self, portions: &[PortionFile<'_>], problems: &mut Problems) {
        for portion in portions.iter().filter(|portion| portion.count > 0) {
            let mut reported = BTreeSet::new();
            for (stream, session) in portion.keys.used_sessions() {
                let is_first = session == DEFAULT_SESSION;
                let opens_first = is_first && portion.keys.open_session_after.is_some();
                let is_opened = opens_first
                    || (self.timeline.values()).any(|step| {
                        step.word() == ActionWord::OpenSession && step.session() == session
                    });
                // For a profile, all of its streams have the same place here.
                if is_opened || portion.name.is_some() && !reported.insert(session) {
                    continue;
                }
                let whose = portion
                    .name
                    .map_or_default(|name| format!(" of the profile {name}"));
                let first = if is_first {
                    "the key `open_session_after`, or "
                } else {
                    ""
                };
                let message = format!(
                    "`traffic`{whose} needs {first}a step with `do: open_session` for data session \
                     {session}"
                );
                problems.add(portion.name.map_or(stream, |_| portion.at), message);
            }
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
                is_group: !group.is_listed,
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
