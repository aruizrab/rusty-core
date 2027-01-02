//! The UPFs of a network and the servers behind them, as a file describes them.

use std::borrow::Borrow;
use std::fmt::Display;

use rusty_core_types::{
    Gather as _, Snssai,
    collections::{BTreeMap, BTreeSet},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Location;

use super::limits::UpfLimitsFile;
use super::timeline::ActionWord;
use super::{
    File, Problems, SliceText, check_repeated_slices, gnb_groups, present, without_default,
};
use crate::{
    Name, Upf, UpfChoice,
    faults::{DATA_NETWORK, UPF},
    spanned::Spanned,
};

/// The most UPFs in a network. Our choice: with 16 slices, there are 2046 addresses left for the
/// phones of each slice at each UPF.
pub(super) const MAX_UPFS: usize = 256;
/// The most servers besides `internet`. Their addresses are in one range for documentation (IETF RFC
/// 5737), without the last one.
pub(super) const MAX_SERVERS: usize = 253;

/// A UPF, and what it reaches.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Upf")]
pub(super) struct UpfFile {
    /// The gNBs that it reaches over N3. All if absent, and `[]` for none.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<Name>", extend("uniqueItems" = true), transform = without_default)]
    gnbs: Option<Names>,
    /// The servers that it reaches over N6, by the names in `servers`, and `internet` for the one that
    /// is always there. All if absent, and `[]` for none.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<Name>", extend("uniqueItems" = true), transform = without_default)]
    servers: Option<Names>,
    /// Other UPFs to which it is connected over N9. It is enough if one of the two says so. None if
    /// absent. The packets of a phone go this way if its data session ends at a UPF that does not reach
    /// its gNB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<Name>", extend("uniqueItems" = true), transform = without_default)]
    upfs: Option<Names>,
    /// The slices whose data sessions it takes. All if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Vec<SliceText>",
        length(min = 1),
        extend("uniqueItems" = true),
        transform = without_default
    )]
    slices: Option<List<Snssai>>,
    /// Its share of the data sessions, compared with the UPFs that the core could choose instead. For
    /// example, one with 3 gets three times as many as one with 1. One with 0 is a spare, which only
    /// gets some if no other can. 1 if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u16", transform = without_default)]
    weight: Option<Spanned<u16>>,
    /// What its links can carry, where that is not as in the section `limits`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "UpfLimitsFile", transform = without_default)]
    pub(super) limits: Option<UpfLimitsFile>,
}

/// A server in the data network, besides `internet`. Which UPFs reach it is up to them.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Server")]
pub(super) struct ServerFile {}

/// Some names, each with its place in the file.
type Names = List<Name>;
type List<T> = Spanned<Vec<Spanned<T>>>;

pub(super) type UpfFiles = Spanned<BTreeMap<Name, Spanned<UpfFile>>>;
pub(super) type ServerFiles = BTreeMap<Name, Spanned<ServerFile>>;

/// Some of the UPFs of a file, a bit for each in the order of their names.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct UpfSet([u64; MAX_UPFS.div_ceil(64)]);

impl FromIterator<usize> for UpfSet {
    fn from_iter<I: IntoIterator<Item = usize>>(upfs: I) -> Self {
        let mut set = Self::default();
        upfs.into_iter().for_each(|upf| set.insert(upf));
        set
    }
}

impl UpfSet {
    const ALL: Self = Self([u64::MAX; _]);

    fn insert(&mut self, upf: usize) {
        if let Some(bits) = self.0.get_mut(upf / 64) {
            *bits |= 1 << (upf % 64);
        }
    }

    pub(super) fn contains(self, upf: usize) -> bool {
        (self.0.get(upf / 64)).is_some_and(|bits| bits & (1 << (upf % 64)) != 0)
    }

    fn and(mut self, other: Self) -> Self {
        for (bits, other) in self.0.iter_mut().zip(other.0) {
            *bits &= other;
        }
        self
    }

    pub(super) fn or(mut self, other: Self) -> Self {
        for (bits, other) in self.0.iter_mut().zip(other.0) {
            *bits |= other;
        }
        self
    }

    pub(super) fn is_empty(self) -> bool {
        self == Self::default()
    }

    fn overlaps(self, other: Self) -> bool {
        self.0
            .iter()
            .zip(other.0)
            .any(|(one, other)| one & other != 0)
    }
}

/// Which UPFs reach each gNB or server, or take each slice.
#[derive(Clone)]
struct ReachedBy<T> {
    /// Those without a list, which reach all.
    all: UpfSet,
    listed: BTreeMap<T, UpfSet>,
}

impl<T: Clone + Ord> ReachedBy<T> {
    /// From the list of each UPF, in the order of their names.
    fn new<'a>(lists: impl Iterator<Item = Option<&'a List<T>>>) -> Self
    where
        T: 'a,
    {
        let mut all = UpfSet::default();
        let mut listed = BTreeMap::<T, UpfSet>::new();
        for (upf, list) in lists.enumerate() {
            let Some(list) = list else {
                all.insert(upf);
                continue;
            };
            for entry in &list.value {
                let upfs = listed.entry(entry.value.clone()).or_default();
                upfs.insert(upf);
            }
        }
        Self { all, listed }
    }

    fn of<Q: Ord + ?Sized>(&self, entry: &Q) -> UpfSet
    where
        T: Borrow<Q>,
    {
        let listed = self.listed.get(entry).copied().unwrap_or_default();
        self.all.or(listed)
    }

    /// Those that reach or take at least one.
    fn of_any(&self) -> UpfSet {
        self.listed.values().copied().fold(self.all, UpfSet::or)
    }
}

/// What the UPFs of a file reach. It is worked out once, because looking through their lists for each
/// step would take minutes in a long file, and `serve` answers nobody meanwhile.
#[derive(Clone)]
pub(super) struct Reach {
    numbers: BTreeMap<Name, usize>,
    gnbs: ReachedBy<Name>,
    servers: ReachedBy<Name>,
    slices: ReachedBy<Snssai>,
    /// For each UPF, those to which it is connected over N9, whoever of the two says so.
    neighbors: Vec<UpfSet>,
    /// For each slice of the network, groups of UPFs. Packets of the slice get from each UPF of a group
    /// to all others in it, and to no other UPF.
    parts: Vec<(Snssai, Vec<UpfSet>)>,
}

impl Reach {
    fn new(upfs: &BTreeMap<Name, Spanned<UpfFile>>, slices: impl Iterator<Item = Snssai>) -> Self {
        let files = || upfs.values().map(|upf| &upf.value);
        let mut numbers = BTreeMap::new();
        for (name, number) in upfs.keys().zip(0..) {
            numbers.insert(name.clone(), number);
        }
        let mut neighbors = vec![UpfSet::default(); upfs.len()];
        for (one, upf) in files().enumerate() {
            let names = upf.upfs.iter().flat_map(|names| &names.value);
            for &other in names.filter_map(|name| numbers.get(&name.value)) {
                neighbors[one].insert(other);
                neighbors[other].insert(one);
            }
        }
        let mut reach = Self {
            numbers,
            gnbs: ReachedBy::new(files().map(|upf| upf.gnbs.as_ref())),
            servers: ReachedBy::new(files().map(|upf| upf.servers.as_ref())),
            slices: ReachedBy::new(files().map(|upf| upf.slices.as_ref())),
            neighbors,
            parts: Vec::new(),
        };
        reach.parts = slices.map(|slice| (slice, reach.parts_of(slice))).collect();
        reach
    }

    fn neighbors_of(&self, upf: usize) -> UpfSet {
        self.neighbors.get(upf).copied().unwrap_or_default()
    }

    fn parts_of(&self, slice: Snssai) -> Vec<UpfSet> {
        let mut parts = Vec::<UpfSet>::new();
        let serving = self.slices.of(&slice);
        for first in 0..self.neighbors.len() {
            if !serving.contains(first) || parts.iter().any(|part| part.contains(first)) {
                continue;
            }
            let (mut part, mut next) = (UpfSet::default(), vec![first]);
            while let Some(upf) = next.pop() {
                if !part.contains(upf) {
                    part.insert(upf);
                    let others = self.neighbors_of(upf).and(serving);
                    next.extend((0..self.neighbors.len()).filter(|&other| others.contains(other)));
                }
            }
            parts.push(part);
        }
        parts
    }

    /// These UPFs and all from which packets get to one of them, if they are of this slice, or of any
    /// slice of the network.
    fn connected_to(&self, upfs: UpfSet, slice: Option<Snssai>) -> UpfSet {
        let parts = self.parts.iter();
        let parts = parts.filter(|(of, _)| slice.is_none_or(|slice| slice == *of));
        let parts = parts.flat_map(|(_, parts)| parts).copied();
        let connected = parts.filter(|part| part.overlaps(upfs));
        connected.fold(UpfSet::default(), UpfSet::or)
    }
}

impl UpfFile {
    /// The gNBs that it lists, if it does.
    pub(super) fn gnbs_mut(&mut self) -> Option<&mut Vec<Spanned<Name>>> {
        self.gnbs.as_mut().map(|gnbs| &mut gnbs.value)
    }

    fn serves(&self, slice: Snssai) -> bool {
        let slices = self.slices.as_ref();
        slices.is_none_or(|slices| slices.value.iter().any(|other| other.value == slice))
    }

    fn reaches_any_server(&self) -> bool {
        (self.servers.as_ref()).is_none_or(|servers| !servers.value.is_empty())
    }
}

impl File {
    /// The UPFs that the file lists, or `None` if there is only the usual one, which reaches
    /// everything.
    pub(super) fn upfs(&self) -> Option<&BTreeMap<Name, Spanned<UpfFile>>> {
        self.network.upfs.as_ref().map(|upfs| &upfs.value)
    }

    /// Whether any UPF passes packets to another one.
    pub(super) fn connects_upfs(&self) -> bool {
        let mut upfs = self.upfs().into_iter().flat_map(BTreeMap::values);
        upfs.any(|upf| {
            let others = upf.value.upfs.as_ref();
            others.is_some_and(|others| !others.value.is_empty())
        })
    }

    pub(super) fn is_upf(&self, name: &str) -> bool {
        match self.upfs() {
            Some(upfs) => upfs.contains_key(name),
            None => name == UPF,
        }
    }

    /// The names of all servers.
    pub(super) fn servers(&self) -> impl Iterator<Item = Name> {
        let usual = Name(DATA_NETWORK.to_owned());
        [usual]
            .into_iter()
            .chain(self.network.servers.keys().cloned())
    }

    pub(super) fn is_server(&self, name: &str) -> bool {
        name == DATA_NETWORK || self.network.servers.contains_key(name)
    }

    /// How many entries the lists of the UPFs have, also those that are not written.
    /// There are so many `gnbs`, and so many in each of their `groups`.
    pub(super) fn listed_by_upfs(&self, gnbs: usize, groups: &BTreeMap<Name, u32>) -> usize {
        let of_upfs = self.upfs().into_iter().flat_map(BTreeMap::values);
        let of_upfs = of_upfs.map(|upf| {
            let length =
                |names: Option<&Names>, all: usize| names.map_or(all, |names| names.value.len());
            let upf = &upf.value;
            let listed = upf.gnbs.as_ref();
            let listed = listed.map(|names| names.value.iter().map(|name| &name.value));
            listed
                .map_or(gnbs, |names| gnb_groups::count(names, groups))
                .saturating_add(length(upf.servers.as_ref(), self.network.servers.len() + 1))
                .saturating_add(length(upf.upfs.as_ref(), 0))
        });
        of_upfs.fold(0, usize::saturating_add)
    }

    /// What the UPFs reach, or `None` if there is only the usual one, which reaches everything, or
    /// more than there can be, which is reported.
    fn reach(&self) -> Option<&Reach> {
        let upfs = self.upfs().filter(|upfs| upfs.len() <= MAX_UPFS)?;
        let slices = self.network.slices.value.iter().map(|slice| slice.value);
        Some(self.reach.get_or_init(|| Reach::new(upfs, slices)))
    }

    /// Whether packets go directly between a UPF and a gNB, a server or another UPF.
    pub(super) fn is_connected(&self, upf: &Name, other: &Name) -> bool {
        let Some(reach) = self.reach() else {
            return true;
        };
        let connected = if let Some(&other) = reach.numbers.get(other) {
            reach.neighbors_of(other)
        } else if self.gnbs.contains_key(other) {
            reach.gnbs.of(other.as_str())
        } else {
            reach.servers.of(other.as_str())
        };
        let number = reach.numbers.get(upf);
        number.is_none_or(|&number| connected.contains(number))
    }

    /// Reports UPFs that reach something that does not exist, and gNBs and servers without a way to
    /// each other.
    pub(super) fn check_user_plane(&self, problems: &mut Problems) {
        if self.network.servers.len() > MAX_SERVERS
            && let Some(server) = self.network.servers.values().next()
        {
            let message = format!("a network has at most {MAX_SERVERS} servers");
            problems.add(server.referenced, message);
        }
        let Some(written) = &self.network.upfs else {
            if let Some(choice) = &self.network.upf_choice {
                let message = "without the key `upfs`, there is only one UPF to choose".to_owned();
                problems.add(choice.referenced, message);
            }
            return;
        };
        if written.value.is_empty() {
            let message = "a network needs a UPF, so leave out the key `upfs` for the usual one";
            return problems.add(written.referenced, message.to_owned());
        }
        if written.value.len() > MAX_UPFS {
            let message = format!("a network has at most {MAX_UPFS} UPFs");
            return problems.add(written.referenced, message);
        }
        for (name, upf) in &written.value {
            self.check_upf(name, upf, problems);
        }
        let Some(reach) = self.reach() else { return };
        self.check_ways_out(&written.value, reach, problems);
        let (to_gnb, to_server) = (reach.gnbs.of_any(), reach.servers.of_any());
        for (slice, (_, parts)) in self.network.slices.value.iter().zip(&reach.parts) {
            let mut parts = parts.iter();
            if !parts.any(|part| part.overlaps(to_gnb) && part.overlaps(to_server)) {
                let message = format!(
                    "no UPF or chain of UPFs for slice {} connects a gNB with a server",
                    slice.value
                );
                problems.add(slice.referenced, message);
            }
        }
        for (name, server) in &self.network.servers {
            if reach.servers.of(name.as_str()).is_empty() {
                let message = format!("no UPF reaches {name}, so add it to `servers` of one");
                problems.add(server.referenced, message);
            }
        }
    }

    fn check_upf(&self, name: &Name, upf: &Spanned<UpfFile>, problems: &mut Problems) {
        let UpfFile {
            gnbs,
            servers,
            upfs,
            slices,
            weight,
            // `check_limits` looks at them.
            limits: _,
        } = &upf.value;
        if let Some(slices) = slices {
            self.check_slices_of_upf(slices, problems);
        }
        if let Some(weight) = weight
            && !upf.value.reaches_any_server()
        {
            let message = "a UPF that reaches no server gets no data sessions to share".to_owned();
            problems.add(weight.referenced, message);
        }
        for names in [gnbs, servers, upfs].into_iter().flatten() {
            let each = names.value.iter();
            problems.repeats(
                each.map(|other| (other.referenced, &other.value)).collect(),
                |other, place| format!("{other} is already {place}"),
            );
        }
        let each = |names: &'_ Option<Names>| -> Vec<(Location, Name)> {
            let names = names.iter().flat_map(|names| &names.value);
            let names = names.map(|name| (name.referenced, name.value.clone()));
            names.collect()
        };
        for (at, gnb) in each(gnbs) {
            if !self.gnbs.contains_key(&gnb) {
                problems.add(at, self.no_gnb(&gnb));
            }
        }
        for (at, server) in each(servers) {
            if !self.is_server(server.as_str()) {
                problems.add(at, no_server(server.as_str()));
            }
        }
        for (at, other) in each(upfs) {
            if other == *name {
                problems.add(at, "a UPF has no connection to itself".to_owned());
            } else if !self.is_upf(other.as_str()) {
                problems.add(at, format!("there is no UPF named {other}"));
            }
        }
    }

    fn check_slices_of_upf(&self, slices: &List<Snssai>, problems: &mut Problems) {
        if slices.value.is_empty() {
            let message = "without a slice, the UPF has nothing to do".to_owned();
            problems.add(slices.referenced, message);
        }
        check_repeated_slices(slices, problems);
        for slice in &slices.value {
            let mut known = self.network.slices.value.iter();
            if !known.any(|known| known.value == slice.value) {
                let message = format!("the network has no slice {}", slice.value);
                problems.add(slice.referenced, message);
            }
        }
    }

    /// Reports each UPF from which no packet gets to a server, and each gNB without a UPF.
    fn check_ways_out(
        &self,
        upfs: &BTreeMap<Name, Spanned<UpfFile>>,
        reach: &Reach,
        problems: &mut Problems,
    ) {
        let serving = reach.connected_to(UpfSet::ALL, None);
        let with_way_out = reach.connected_to(reach.servers.of_any(), None);
        for (number, (name, upf)) in upfs.iter().enumerate() {
            // One that takes no slice of the network has been reported.
            if serving.contains(number) && !with_way_out.contains(number) {
                let message = format!("no packet gets from {name} to a server");
                problems.add(upf.referenced, message);
            }
        }
        // The gNBs of a group are all at one place.
        let mut reported = BTreeSet::new();
        for (gnb, of_gnb) in &self.gnbs {
            let at = of_gnb.id.referenced;
            if reach.gnbs.of(gnb.as_str()).is_empty() && reported.insert((at.line(), at.column())) {
                let message = format!("no UPF reaches {gnb}, so add it to `gnbs` of one");
                problems.add(at, message);
            }
        }
    }

    /// Why these phones cannot use a server, if it does not exist or they have no way to it.
    ///
    /// `slice` is the one of all their data sessions, if that is known. Which UPF a phone gets is up to
    /// the core, so there may be no way in the run either.
    pub(super) fn why_no_server(
        &self,
        server: &str,
        gnbs: &Gnbs<'_>,
        slice: Option<Snssai>,
    ) -> Option<String> {
        if !self.is_server(server) {
            return Some(no_server(server));
        }
        let reach = self.reach()?;
        let usable = reach.connected_to(reach.servers.of(server), slice);
        // A gNB that does not exist has been reported.
        let has_way = |gnb: &Name| {
            !self.gnbs.contains_key(gnb) || reach.gnbs.of(gnb.as_str()).overlaps(usable)
        };
        let for_slice = match slice {
            Some(slice) if self.network.slices.value.len() > 1 => format!(" for slice {slice}"),
            _ => String::new(),
        };
        let no_way = |from: &dyn Display| {
            format!("no UPF{for_slice} brings packets from {from} to {server}")
        };
        match gnbs {
            Gnbs::Each(gnbs) => gnbs.iter().find(|gnb| !has_way(gnb)).map(|gnb| no_way(gnb)),
            Gnbs::Any(gnbs) if gnbs.is_empty() || gnbs.iter().any(|gnb| has_way(gnb)) => None,
            Gnbs::Any(gnbs) => Some(match gnbs.as_slice() {
                [gnb] => no_way(gnb),
                _ => no_way(&"a gNB of these phones"),
            }),
        }
    }

    /// Says which groups move between gNBs that the UPF of their data sessions does not all reach. A data
    /// session keeps its UPF, so it carries nothing at some of them.
    pub(super) fn reach_hints(&self, hints: &mut Problems) {
        // Whose sessions they open is not worth finding out.
        let mut steps = self.timeline.values();
        let steps_open = steps.any(|step| step.word() == ActionWord::OpenSession);
        for group in self.groups.values() {
            let gnbs = &group.gnbs;
            let gnbs: Vec<_> = gnbs.value.iter().map(|gnb| &gnb.value).collect();
            let portions = group.portions(&self.profiles).into_iter();
            // Without a place, `mobility` does nothing.
            let mut lost = portions
                .filter(|_| group.place().is_some())
                .filter(|portion| portion.count > 0 && portion.keys.moves())
                .filter(|portion| steps_open || portion.keys.open_session_after.is_some())
                .filter_map(|portion| self.leaves_its_upf(&gnbs, portion.only_slice()));
            if let Some((from, upf, to)) = lost.next() {
                let message = format!(
                    "these phones can move from {from} to {to}. If they open a data session at \
                     {from}, it carries nothing at {to}, because its UPF {upf} does not reach {to}"
                );
                hints.add(group.gnbs.referenced, message);
            }
        }
    }

    /// Where a phone with these gNBs can open a data session, the UPF that it gets there, and a gNB that
    /// this one does not reach. `None` if a slice that the phone could use has no such case.
    fn leaves_its_upf<'a>(
        &'a self,
        gnbs: &[&'a Name],
        slice: Option<Snssai>,
    ) -> Option<(&'a Name, &'a Name, &'a Name)> {
        let reach = self.reach()?;
        let slices = match slice {
            Some(slice) => vec![slice],
            None => (self.network.slices.value.iter().map(|it| it.value)).collect(),
        };
        let of_slice = |slice: &Snssai| {
            let usable = reach.slices.of(slice).and(reach.servers.of_any());
            // The first gNB that each UPF does not reach. With large groups of gNBs, looking for it from each
            // gNB again would take minutes.
            let mut beyond = BTreeMap::new();
            gnbs.iter().find_map(|&from| {
                let chosen = self.chosen_among(reach.gnbs.of(from.as_str()).and(usable));
                chosen.into_iter().find_map(|(number, upf)| {
                    let to = *beyond.entry(number).or_insert_with(|| {
                        let mut others = gnbs.iter();
                        others.find(|to| !reach.gnbs.of(to.as_str()).contains(number))
                    });
                    Some((from, upf, *to?))
                })
            })
        };
        let found: Option<Vec<_>> = slices.iter().map(of_slice).collect();
        found?.into_iter().next()
    }

    /// Those of these UPFs that the core takes if all of them work, with their numbers.
    fn chosen_among(&self, upfs: UpfSet) -> Vec<(usize, &Name)> {
        let all = self.upfs().into_iter().flatten().enumerate();
        let mut left: Vec<_> = all.filter(|(number, _)| upfs.contains(*number)).collect();
        let is_spare =
            |upf: &UpfFile| (upf.weight.as_ref()).is_some_and(|weight| weight.value == 0);
        if left.iter().any(|(_, (_, upf))| !is_spare(&upf.value)) {
            left.retain(|(_, (_, upf))| !is_spare(&upf.value));
        }
        let choice = self.network.upf_choice.as_ref();
        if choice.is_none_or(|choice| choice.value.0 == UpfChoice::Nearest) {
            let gnbs = |upf: &UpfFile| {
                let gnbs = upf.gnbs.as_ref();
                gnbs.map_or(self.gnbs.len(), |gnbs| gnbs.value.len())
            };
            let fewest = left.iter().map(|(_, (_, upf))| gnbs(&upf.value)).min();
            left.retain(|(_, (_, upf))| Some(gnbs(&upf.value)) == fewest);
        }
        let left = left.into_iter();
        left.map(|(number, (name, _))| (number, name)).collect()
    }

    /// The slices of a UPF, or `None` if it has all, also if the file spells that out.
    fn chosen_slices(&self, upf: &UpfFile) -> Option<BTreeSet<Snssai>> {
        let mut all = self.network.slices.value.iter();
        if all.all(|slice| upf.serves(slice.value)) {
            return None;
        }
        let slices = upf.slices.as_ref()?.value.iter();
        Some(slices.map(|slice| slice.value).gather())
    }

    /// What the UPFs reach, with everything spelled out. Empty if there is only the usual one.
    pub(super) fn all_upfs(&self) -> BTreeMap<Name, Upf> {
        let gnbs: BTreeSet<_> = self.gnbs.keys().cloned().gather();
        let internet = Name(DATA_NETWORK.to_owned());
        let servers = self.network.servers.keys().cloned().chain([internet]);
        let servers: BTreeSet<_> = servers.gather();
        let listed = |names: &Option<Names>, all: &BTreeSet<Name>| match names {
            None => all.clone(),
            Some(names) => names.value.iter().map(|name| name.value.clone()).gather(),
        };
        let mut upfs = BTreeMap::new();
        let Some(written) = self.upfs() else {
            return upfs;
        };
        for (name, upf) in written {
            let mut connected = BTreeSet::new();
            for other in written.keys() {
                if other != name && self.is_connected(name, other) {
                    connected.insert(other.clone());
                }
            }
            let weight = upf.value.weight.as_ref();
            let upf = Upf {
                gnbs: listed(&upf.value.gnbs, &gnbs),
                servers: listed(&upf.value.servers, &servers),
                upfs: connected,
                slices: self.chosen_slices(&upf.value),
                // One alone gets all data sessions.
                weight: match weight {
                    Some(weight) if written.len() > 1 => weight.value,
                    _ => 1,
                },
                limits: self.limits_of_upf(&upf.value),
            };
            upfs.insert(name.clone(), upf);
        }
        // A file without problems has a UPF for each gNB, so a single one reaches all of them.
        let is_usual = |(name, upf): (&Name, &Upf)| {
            name.as_str() == UPF && upf.servers == servers && upf.limits.is_none()
        };
        if upfs.len() == 1 && upfs.iter().all(is_usual) {
            return BTreeMap::new();
        }
        upfs
    }
}

/// The gNBs that phones use.
pub(super) enum Gnbs<'a> {
    /// Each of them is the only one of some phone.
    Each(Vec<&'a Name>),
    /// A phone can use all of them.
    Any(Vec<&'a Name>),
}

/// `None` for the server that is always there, so that a file can also spell that out.
pub(super) fn chosen_server(server: Option<Spanned<Name>>) -> Option<Name> {
    let server = server.map(|server| server.value);
    server.filter(|server| server.as_str() != DATA_NETWORK)
}

pub(super) fn no_server(name: &str) -> String {
    format!("there is no server named {name}")
}
