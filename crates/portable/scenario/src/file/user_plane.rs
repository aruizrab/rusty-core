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
#[derive(Deserialize, JsonSchema)]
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
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Server")]
pub(super) struct ServerFile {}

/// Some names, each with its place in the file.
type Names = Spanned<Vec<Spanned<Name>>>;

pub(super) type UpfFiles = Spanned<BTreeMap<Name, Spanned<UpfFile>>>;
pub(super) type ServerFiles = BTreeMap<Name, Spanned<ServerFile>>;

fn contains(names: Option<&Names>, name: &str) -> bool {
    names.is_some_and(|names| names.value.iter().any(|other| other.value.as_str() == name))
}

impl UpfFile {
    pub(super) fn reaches_gnb(&self, gnb: &str) -> bool {
        self.gnbs.is_none() || contains(self.gnbs.as_ref(), gnb)
    }

    pub(super) fn reaches_server(&self, server: &str) -> bool {
        self.servers.is_none() || contains(self.servers.as_ref(), server)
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

    /// Whether packets go directly between a UPF and a gNB, or a server.
    pub(super) fn is_connected(&self, upf: &Name, other: &Name) -> bool {
        let Some(upf) = self.upfs().and_then(|upfs| upfs.get(upf)) else {
            return true;
        };
        if self.gnbs.contains_key(other) {
            upf.value.reaches_gnb(other.as_str())
        } else {
            upf.value.reaches_server(other.as_str())
        }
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
        self.check_ways_out(&written.value, problems);
        for (name, server) in &self.network.servers {
            let mut upfs = written.value.values();
            if !upfs.any(|upf| upf.value.reaches_server(name.as_str())) {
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
                |other, line| format!("{other} is already on line {line}"),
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
                problems.add(at, no_server(&server));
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
    fn check_ways_out(&self, upfs: &BTreeMap<Name, Spanned<UpfFile>>, problems: &mut Problems) {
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
        for (name, upf) in upfs {
            if !with_way_out.contains(name) {
                let message = format!("no packet gets from {name} to a server");
                problems.add(upf.referenced, message);
            }
        }
        for (gnb, of_gnb) in &self.gnbs {
            let reached_by = || {
                let upfs = upfs.iter();
                upfs.filter(|(_, upf)| upf.value.reaches_gnb(gnb.as_str()))
            };
            let message = if reached_by().next().is_none() {
                format!("no UPF reaches {gnb}, so add it to `gnbs` of one")
            } else if reached_by().any(|(_, upf)| upf.value.reaches_any_server()) {
                continue;
            } else if reached_by().any(|(name, _)| with_way_out.contains(name)) {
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

    /// Reports a server that does not exist, or to which the phones have no way.
    ///
    /// Which UPF a phone gets is up to the core, so there may be no way in the run either.
    pub(super) fn check_server(
        &self,
        server: Option<&Spanned<Name>>,
        otherwise: Location,
        gnbs: &Gnbs<'_>,
        problems: &mut Problems,
    ) {
        let name = server.map_or(DATA_NETWORK, |server| server.value.as_str());
        let at = server.map_or(otherwise, |server| server.referenced);
        if !self.is_server(name) {
            return problems.add(at, format!("there is no server named {name}"));
        }
        let Some(upfs) = self.upfs() else { return };
        // A gNB that does not exist has been reported.
        let has_way = |gnb: &Name| {
            let mut upfs = upfs.values().map(|upf| &upf.value);
            !self.gnbs.contains_key(gnb)
                || upfs.any(|upf| upf.reaches_gnb(gnb.as_str()) && upf.reaches_server(name))
        };
        let message = match gnbs {
            Gnbs::Each(gnbs) => match gnbs.iter().find(|gnb| !has_way(gnb)) {
                Some(gnb) => format!("no UPF reaches both {gnb} and {name}"),
                None => return,
            },
            Gnbs::Any(gnbs) if gnbs.is_empty() || gnbs.iter().any(|gnb| has_way(gnb)) => return,
            Gnbs::Any(_) => format!("no UPF reaches both {name} and a gNB of these phones"),
        };
        problems.add(at, message);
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
        // A file without problems has a UPF for each gNB and server, so this one reaches everything.
        if upfs.len() == 1 && upfs.keys().any(|name| name.as_str() == UPF) {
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

fn no_server(name: &Name) -> String {
    format!("there is no server named {name}")
}
