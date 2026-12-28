//! The UPFs of a network and the servers behind them, as a file describes them.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::{Location, Spanned};

use super::{File, Problems, no_gnb, present, without_default};
use crate::{
    Name, Upf,
    faults::{DATA_NETWORK, UPF},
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
    /// absent. The core does not send packets this way yet.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<Name>", extend("uniqueItems" = true), transform = without_default)]
    upfs: Option<Names>,
}

/// A server in the data network, besides `internet`. Which UPFs reach it is up to them.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Server")]
pub(super) struct ServerFile {}

/// Some names, each with its place in the file.
type Names = Spanned<Vec<Spanned<Name>>>;

pub(super) type UpfFiles = Spanned<BTreeMap<Name, Spanned<UpfFile>>>;
pub(super) type ServerFiles = BTreeMap<Name, Spanned<ServerFile>>;

/// Some of the UPFs of a file, a bit for each in the order of their names.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct UpfSet([u64; MAX_UPFS.div_ceil(64)]);

impl UpfSet {
    fn insert(&mut self, upf: usize) {
        if let Some(bits) = self.0.get_mut(upf / 64) {
            *bits |= 1 << (upf % 64);
        }
    }

    fn contains(self, upf: usize) -> bool {
        (self.0.get(upf / 64)).is_some_and(|bits| bits & (1 << (upf % 64)) != 0)
    }

    fn is_empty(self) -> bool {
        self == Self::default()
    }

    fn overlaps(self, other: Self) -> bool {
        self.0
            .iter()
            .zip(other.0)
            .any(|(one, other)| one & other != 0)
    }
}

/// Which UPFs reach each gNB, or each server.
#[derive(Clone, Default)]
struct ReachedBy {
    /// Those without a list, which reach all.
    all: UpfSet,
    listed: BTreeMap<Name, UpfSet>,
}

impl ReachedBy {
    fn add(&mut self, upf: usize, names: Option<&Names>) {
        let Some(names) = names else {
            return self.all.insert(upf);
        };
        for name in &names.value {
            let listed = self.listed.entry(name.value.clone()).or_default();
            listed.insert(upf);
        }
    }

    fn of(&self, name: &str) -> UpfSet {
        let mut upfs = self.listed.get(name).copied().unwrap_or_default();
        for (bits, all) in upfs.0.iter_mut().zip(self.all.0) {
            *bits |= all;
        }
        upfs
    }
}

/// What the UPFs of a file reach. It is worked out once, because looking through their lists for each
/// step would take minutes in a long file, and `serve` answers nobody meanwhile.
#[derive(Clone)]
pub(super) struct Reach {
    numbers: BTreeMap<Name, usize>,
    gnbs: ReachedBy,
    servers: ReachedBy,
}

impl Reach {
    fn new(upfs: &BTreeMap<Name, Spanned<UpfFile>>) -> Self {
        let (mut gnbs, mut servers) = (ReachedBy::default(), ReachedBy::default());
        for (number, upf) in upfs.values().enumerate() {
            gnbs.add(number, upf.value.gnbs.as_ref());
            servers.add(number, upf.value.servers.as_ref());
        }
        let numbers = upfs.keys().cloned().zip(0..).collect();
        Self {
            numbers,
            gnbs,
            servers,
        }
    }
}

impl UpfFile {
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

    pub(super) fn is_upf(&self, name: &str) -> bool {
        match self.upfs() {
            Some(upfs) => upfs.contains_key(name),
            None => name == UPF,
        }
    }

    pub(super) fn is_server(&self, name: &str) -> bool {
        name == DATA_NETWORK || self.network.servers.contains_key(name)
    }

    /// How many entries the lists of the UPFs have, also those that are not written.
    pub(super) fn listed_by_upfs(&self) -> usize {
        let of_upfs = self.upfs().into_iter().flat_map(BTreeMap::values);
        let of_upfs = of_upfs.map(|upf| {
            let length =
                |names: Option<&Names>, all: usize| names.map_or(all, |names| names.value.len());
            let upf = &upf.value;
            length(upf.gnbs.as_ref(), self.gnbs.len())
                + length(upf.servers.as_ref(), self.network.servers.len() + 1)
                + length(upf.upfs.as_ref(), 0)
        });
        of_upfs.sum()
    }

    /// What the UPFs reach, or `None` if there is only the usual one, which reaches everything, or
    /// more than there can be, which is reported.
    fn reach(&self) -> Option<&Reach> {
        let upfs = self.upfs().filter(|upfs| upfs.len() <= MAX_UPFS)?;
        Some(self.reach.get_or_init(|| Reach::new(upfs)))
    }

    /// Whether packets go directly between a UPF and a gNB, or a server.
    pub(super) fn is_connected(&self, upf: &Name, other: &Name) -> bool {
        let Some(reach) = self.reach() else {
            return true;
        };
        let reached_by = if self.gnbs.contains_key(other) {
            &reach.gnbs
        } else {
            &reach.servers
        };
        let number = reach.numbers.get(upf);
        number.is_none_or(|&number| reached_by.of(other.as_str()).contains(number))
    }

    /// The UPFs to which each one is connected, whoever of the two says so.
    fn connections(&self) -> BTreeMap<&Name, BTreeSet<&Name>> {
        let mut connections: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        for (name, upf) in self.upfs().into_iter().flatten() {
            for other in upf.value.upfs.iter().flat_map(|upfs| &upfs.value) {
                connections.entry(name).or_default().insert(&other.value);
                connections.entry(&other.value).or_default().insert(name);
            }
        }
        connections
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
        } = &upf.value;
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
                problems.add(at, no_gnb(&gnb));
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

    /// Reports each UPF from which no packet gets to a server, and each gNB without a UPF from which one
    /// does.
    fn check_ways_out(
        &self,
        upfs: &BTreeMap<Name, Spanned<UpfFile>>,
        reach: &Reach,
        problems: &mut Problems,
    ) {
        let connections = self.connections();
        // From those that reach a server themselves, along the connections.
        let direct = upfs.iter();
        let direct = direct.filter(|(_, upf)| upf.value.reaches_any_server());
        let mut next: Vec<_> = direct.map(|(name, _)| name).collect();
        let mut with_way_out: BTreeSet<_> = next.iter().copied().collect();
        while let Some(upf) = next.pop() {
            for other in connections.get(upf).into_iter().flatten().copied() {
                if with_way_out.insert(other) {
                    next.push(other);
                }
            }
        }
        let (mut to_server, mut out) = (UpfSet::default(), UpfSet::default());
        for (number, (name, upf)) in upfs.iter().enumerate() {
            if upf.value.reaches_any_server() {
                to_server.insert(number);
            }
            if with_way_out.contains(name) {
                out.insert(number);
            } else {
                let message = format!("no packet gets from {name} to a server");
                problems.add(upf.referenced, message);
            }
        }
        for (gnb, of_gnb) in &self.gnbs {
            let reached_by = reach.gnbs.of(gnb.as_str());
            let message = if reached_by.is_empty() {
                format!("no UPF reaches {gnb}, so add it to `gnbs` of one")
            } else if reached_by.overlaps(to_server) {
                continue;
            } else if reached_by.overlaps(out) {
                format!(
                    "{gnb} gets to a server only through a second UPF, and the core cannot send \
                     packets from one UPF to another yet"
                )
            } else {
                // The UPFs have been reported.
                continue;
            };
            problems.add(of_gnb.id.referenced, message);
        }
    }

    /// Why these phones cannot use a server, if it does not exist or they have no way to it.
    ///
    /// Which UPF a phone gets is up to the core, so there may be no way in the run either.
    pub(super) fn why_no_server(&self, server: &str, gnbs: &Gnbs<'_>) -> Option<String> {
        if !self.is_server(server) {
            return Some(no_server(server));
        }
        let reach = self.reach()?;
        let to_server = reach.servers.of(server);
        // A gNB that does not exist has been reported.
        let has_way = |gnb: &Name| {
            !self.gnbs.contains_key(gnb) || reach.gnbs.of(gnb.as_str()).overlaps(to_server)
        };
        match gnbs {
            Gnbs::Each(gnbs) => {
                let without = gnbs.iter().find(|gnb| !has_way(gnb))?;
                Some(format!("no UPF reaches both {without} and {server}"))
            }
            Gnbs::Any(gnbs) if gnbs.is_empty() || gnbs.iter().any(|gnb| has_way(gnb)) => None,
            Gnbs::Any(_) => Some(format!(
                "no UPF reaches both {server} and a gNB of these phones"
            )),
        }
    }

    /// What the UPFs reach, with everything spelled out. Empty if there is only the usual one.
    pub(super) fn all_upfs(&self) -> BTreeMap<Name, Upf> {
        let gnbs: BTreeSet<_> = self.gnbs.keys().cloned().collect();
        let internet = Name(DATA_NETWORK.to_owned());
        let servers = self.network.servers.keys().cloned().chain([internet]);
        let servers: BTreeSet<_> = servers.collect();
        let mut connections = self.connections();
        let listed = |names: &Option<Names>, all: &BTreeSet<Name>| match names {
            None => all.clone(),
            Some(names) => names.value.iter().map(|name| name.value.clone()).collect(),
        };
        let upfs = self.upfs().into_iter().flatten().map(|(name, upf)| {
            let connected = connections.remove(name).unwrap_or_default();
            let upf = Upf {
                gnbs: listed(&upf.value.gnbs, &gnbs),
                servers: listed(&upf.value.servers, &servers),
                upfs: connected.into_iter().cloned().collect(),
            };
            (name.clone(), upf)
        });
        let upfs: BTreeMap<_, _> = upfs.collect();
        // A file without problems has a UPF for each gNB, so a single one reaches all of them.
        let is_usual = |(name, upf): (&Name, &Upf)| name.as_str() == UPF && upf.servers == servers;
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

fn no_server(name: &str) -> String {
    format!("there is no server named {name}")
}
