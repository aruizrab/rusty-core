//! The UPFs of a network and the servers behind them, as a file describes them.

use std::collections::{BTreeMap, BTreeSet};

use rusty_core_types::Snssai;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::{Location, Spanned};

use super::{File, Problems, SliceText, check_repeated_slices, no_gnb, present, without_default};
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
    slices: Option<Spanned<Vec<Spanned<Snssai>>>>,
    /// Its share of the data sessions, compared with the UPFs that the core could choose instead. For
    /// example, one with 3 gets three times as many as one with 1. One with 0 is a spare, which only
    /// gets some if no other can. 1 if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u16", transform = without_default)]
    weight: Option<Spanned<u16>>,
}

/// A server in the data network, besides `internet`. Which UPFs reach it is up to them.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Server")]
pub(super) struct ServerFile {}

/// Some names, each with its place in the file.
type Names = Spanned<Vec<Spanned<Name>>>;

/// For each slice, which UPFs are connected, see [`File::parts`].
pub(super) type Parts = BTreeMap<Snssai, BTreeMap<Name, usize>>;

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

    /// Whether packets go directly between a UPF and a gNB, a server or another UPF.
    pub(super) fn is_connected(&self, upf: &Name, other: &Name) -> bool {
        let names_other = |upf: &UpfFile, name: &Name| contains(upf.upfs.as_ref(), name.as_str());
        let upfs = self.upfs();
        let of = |name| upfs.and_then(|upfs| upfs.get(name)).map(|it| &it.value);
        let (name, Some(upf)) = (upf, of(upf)) else {
            return true;
        };
        if let Some(other_upf) = of(other) {
            return names_other(upf, other) || names_other(other_upf, name);
        }
        if self.gnbs.contains_key(other) {
            upf.reaches_gnb(other.as_str())
        } else {
            upf.reaches_server(other.as_str())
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

    /// For each slice, the UPFs that serve it, with a number that those have in common between which
    /// packets of the slice get.
    fn parts(&self) -> &Parts {
        self.network.parts.get_or_init(|| {
            let connections = self.connections();
            let slices = self.network.slices.value.iter().map(|slice| slice.value);
            let parts = slices.map(|slice| {
                let upfs = self.upfs().into_iter().flatten();
                let serving = upfs.filter(|(_, upf)| upf.value.serves(slice));
                let serving: BTreeSet<_> = serving.map(|(name, _)| name).collect();
                let mut part = BTreeMap::new();
                for (number, &first) in serving.iter().enumerate() {
                    let mut next = vec![first];
                    while let Some(upf) = next.pop() {
                        if part.contains_key(upf) {
                            continue;
                        }
                        part.insert(upf.clone(), number);
                        let others = connections.get(upf).into_iter().flatten().copied();
                        next.extend(others.filter(|other| serving.contains(other)));
                    }
                }
                (slice, part)
            });
            parts.collect()
        })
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
        self.check_ways_out(&written.value, problems);
        for slice in &self.network.slices.value {
            let mut upfs = written.value.values().map(|upf| &upf.value);
            if !upfs.any(|upf| upf.serves(slice.value) && upf.reaches_any_server()) {
                let message = format!(
                    "no UPF that reaches a server takes data sessions of slice {}",
                    slice.value
                );
                problems.add(slice.referenced, message);
            }
        }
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
            slices,
            weight,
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

    fn check_slices_of_upf(&self, slices: &Spanned<Vec<Spanned<Snssai>>>, problems: &mut Problems) {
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
    fn check_ways_out(&self, upfs: &BTreeMap<Name, Spanned<UpfFile>>, problems: &mut Problems) {
        let reaches_any_server = |upf: &Name| upfs[upf].value.reaches_any_server();
        let mut with_way_out = BTreeSet::new();
        for part in self.parts().values() {
            let direct = part.iter().filter(|(upf, _)| reaches_any_server(upf));
            let direct: BTreeSet<_> = direct.map(|(_, number)| number).collect();
            let part = part.iter().filter(|(_, number)| direct.contains(number));
            with_way_out.extend(part.map(|(upf, _)| upf));
        }
        for (name, upf) in upfs {
            // One that takes no slice of the network has been reported.
            let mut parts = self.parts().values();
            if parts.any(|part| part.contains_key(name)) && !with_way_out.contains(name) {
                let message = format!("no packet gets from {name} to a server");
                problems.add(upf.referenced, message);
            }
        }
        for (gnb, of_gnb) in &self.gnbs {
            let mut upfs = upfs.values();
            if !upfs.any(|upf| upf.value.reaches_gnb(gnb.as_str())) {
                let message = format!("no UPF reaches {gnb}, so add it to `gnbs` of one");
                problems.add(of_gnb.id.referenced, message);
            }
        }
    }

    /// Reports a server that does not exist, or to which the phones have no way.
    ///
    /// `slice` is the one of all their data sessions, if that is known. Which UPF a phone gets is up to
    /// the core, so there may be no way in the run either.
    pub(super) fn check_server(
        &self,
        server: Option<&Spanned<Name>>,
        otherwise: Location,
        gnbs: &Gnbs<'_>,
        slice: Option<Snssai>,
        problems: &mut Problems,
    ) {
        let name = server.map_or(DATA_NETWORK, |server| server.value.as_str());
        let at = server.map_or(otherwise, |server| server.referenced);
        if !self.is_server(name) {
            return problems.add(at, format!("there is no server named {name}"));
        }
        let Some(upfs) = self.upfs() else { return };
        // A gNB that does not exist has been reported.
        let parts = self.parts().iter();
        let parts = parts.filter(|(of, _)| slice.is_none_or(|slice| slice == **of));
        // For each slice, those from which packets get to the server.
        let parts: Vec<(_, BTreeSet<_>)> = parts
            .map(|(_, part)| {
                let direct = part.iter();
                let direct = direct.filter(|(upf, _)| upfs[*upf].value.reaches_server(name));
                (part, direct.map(|(_, number)| number).collect())
            })
            .collect();
        let has_way = |gnb: &Name| {
            let is_near = |upf: &Name| upfs[upf].value.reaches_gnb(gnb.as_str());
            !self.gnbs.contains_key(gnb)
                || (parts.iter()).any(|(part, with_server)| {
                    let mut part = part.iter();
                    part.any(|(upf, number)| with_server.contains(number) && is_near(upf))
                })
        };
        let for_slice = match slice {
            Some(slice) if self.network.slices.value.len() > 1 => format!(" for slice {slice}"),
            _ => String::new(),
        };
        let message = match gnbs {
            Gnbs::Each(gnbs) => match gnbs.iter().find(|gnb| !has_way(gnb)) {
                Some(gnb) => format!("no UPF{for_slice} brings packets from {gnb} to {name}"),
                None => return,
            },
            Gnbs::Any(gnbs) if gnbs.is_empty() || gnbs.iter().any(|gnb| has_way(gnb)) => return,
            Gnbs::Any(_) => {
                format!("no UPF{for_slice} brings packets from a gNB of these phones to {name}")
            }
        };
        problems.add(at, message);
    }

    /// The slices of a UPF, or `None` if it has all, also if the file spells that out.
    fn chosen_slices(&self, upf: &UpfFile) -> Option<BTreeSet<Snssai>> {
        let mut all = self.network.slices.value.iter();
        if all.all(|slice| upf.serves(slice.value)) {
            return None;
        }
        let slices = upf.slices.as_ref()?.value.iter();
        Some(slices.map(|slice| slice.value).collect())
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
                slices: self.chosen_slices(&upf.value),
                weight: upf.value.weight.as_ref().map_or(1, |weight| weight.value),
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
