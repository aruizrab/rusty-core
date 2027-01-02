//! Which limits in a file something can wait at, from the start or because of a step.

use rusty_core_types::collections::{BTreeMap, BTreeSet};

use super::File;
use super::timeline::{ActionWord, StepFile};
use super::user_plane::{UpfFile, UpfSet};
use crate::{
    EventLimit, FaultInterface, LimitChange, Limited, LinkLimits, Name, NewLimit,
    events::{Kind, LimitRows, SMF},
    spanned::Spanned,
};

/// Worked out once for a file, because thousands of steps can ask.
pub(super) struct CanFill {
    /// Each limit with the node and the peer of its rows.
    places: BTreeSet<(EventLimit, End, End)>,
    /// The UPFs of the file, in the order of their names.
    upfs: BTreeMap<Name, usize>,
    /// To which UPFs each other end of N3, N4, N6 and N9 has a rate without any step, if the file lists any. There can be
    /// very many of these pairs.
    to_upfs: BTreeMap<(EventLimit, End), UpfSet>,
    /// A step has a mistake of its own, so nobody knows what it sets.
    is_unclear: bool,
}

/// Under what one end of a limit can be found.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum End {
    /// The limit is for everybody.
    Any,
    /// It is for one of this kind.
    Some(Kind),
    Named(Name),
}

const ANY: &[End] = &[End::Any];

/// Everything that a limit of this gNB can be found under. A step can also wait for any gNB of its group.
fn ends_of_gnb(file: &File, name: &Name) -> Vec<End> {
    let group = file.gnb_group_of(name).map(End::Named);
    let own = [End::Some(Kind::Gnb), End::Named(name.clone())];
    own.into_iter().chain(group).collect()
}

impl CanFill {
    pub(super) fn of(file: &File) -> Self {
        let mut found = Self {
            places: BTreeSet::new(),
            upfs: BTreeMap::new(),
            to_upfs: BTreeMap::new(),
            is_unclear: false,
        };
        found.add_usual(file);
        found.add_steps(file);
        // As soon as anything says something about a rate, everybody keeps to all of them.
        if !file.contracts.is_empty() || file.timeline.values().any(StepFile::sets_rate) {
            found.add(EventLimit::SessionRate, ANY, ANY);
            found.add(EventLimit::PhoneRate, ANY, ANY);
        }
        if file.has_slice_rates() {
            found.add(EventLimit::SliceRate, ANY, ANY);
        }
        if file.has_flows_with_rates() {
            found.add(EventLimit::FlowRate, ANY, ANY);
        }
        let mut contracts = file.contracts.values();
        if contracts.any(|contract| contract.value.stops()) {
            found.add(EventLimit::IncludedData, ANY, ANY);
        }
        found
    }

    /// Whether something can wait at the limit of these rows. `ends` are the node and the peer that they have to name.
    pub(super) fn has(&self, rows: &LimitRows, [node, peer]: [Option<&Name>; 2]) -> bool {
        let wanted = |name: Option<&Name>, kind: Option<Kind>| {
            let one = name.cloned().map(End::Named);
            let one = one.or_else(|| kind.map(End::Some));
            [Some(End::Any), one].into_iter().flatten()
        };
        self.is_unclear
            || self.has_to_upf(rows, [node, peer])
            || wanted(node, Some(rows.node)).any(|node| {
                wanted(peer, rows.peer)
                    .any(|peer| self.places.contains(&(rows.limit, node.clone(), peer)))
            })
    }

    /// The same for the rates that links to UPFs have without any step.
    fn has_to_upf(&self, rows: &LimitRows, [node, peer]: [Option<&Name>; 2]) -> bool {
        let (upf, other, kind) = if rows.node == Kind::Upf {
            (node, peer, rows.peer)
        } else {
            (peer, node, Some(rows.node))
        };
        let other = other.cloned().map(End::Named);
        let other = other.or_else(|| kind.map(End::Some));
        let upfs = other.and_then(|other| self.to_upfs.get(&(rows.limit, other)));
        upfs.is_some_and(|upfs| match upf {
            Some(name) => self.upfs.get(name).is_some_and(|upf| upfs.contains(*upf)),
            None => !upfs.is_empty(),
        })
    }

    fn add(&mut self, limit: EventLimit, nodes: &[End], peers: &[End]) {
        for node in nodes {
            let places = peers.iter();
            let places = places.map(|peer| (limit, node.clone(), peer.clone()));
            self.places.extend(places);
        }
    }

    fn add_usual(&mut self, file: &File) {
        let usual = file.usual_limits().all;
        let has_rate = |links: &BTreeMap<_, LinkLimits>, interface| {
            let link = links.get(&interface);
            link.is_some_and(|link| link.rate.is_some())
        };
        let upfs = file.upfs();
        if let Some(upfs) = upfs {
            self.add_upfs(file, &usual, upfs);
        }
        for (limit, interface) in [
            (EventLimit::N4, FaultInterface::N4),
            (EventLimit::N6, FaultInterface::N6),
        ] {
            if upfs.is_none() && has_rate(&usual.links, interface) {
                self.add(limit, ANY, ANY);
            }
        }
        for (name, gnb) in &file.gnbs {
            let limits = gnb.limits(&usual);
            let gnb = ends_of_gnb(file, name);
            for (limit, is_there) in [
                (EventLimit::Downlink, limits.cell.downlink.is_some()),
                (EventLimit::Uplink, limits.cell.uplink.is_some()),
                (EventLimit::Phones, limits.cell.phones.is_some()),
                // Its limits count for what it sends there.
                (EventLimit::Xn, has_rate(&limits.links, FaultInterface::Xn)),
            ] {
                if is_there {
                    self.add(limit, &gnb, ANY);
                }
            }
            for (limit, interface, is_known) in [
                (EventLimit::N2, FaultInterface::N2, false),
                (EventLimit::N3, FaultInterface::N3, upfs.is_some()),
            ] {
                if !is_known && has_rate(&limits.links, interface) {
                    self.add(limit, &gnb, ANY);
                    self.add(limit, ANY, &gnb);
                }
            }
        }
    }

    /// Each UPF can have rates of its own, and does not reach everything.
    fn add_upfs(&mut self, file: &File, usual: &Limited, upfs: &BTreeMap<Name, Spanned<UpfFile>>) {
        self.upfs = upfs.keys().cloned().zip(0..).collect();
        let links = |interface| {
            let upfs = upfs.iter().zip(0..);
            let links = upfs.map(move |((name, upf), number)| {
                let link = File::usual_link(usual, interface, Some(&upf.value));
                (number, name, link)
            });
            links.collect::<Vec<_>>()
        };
        let n4 = links(FaultInterface::N4);
        let n4 = n4.iter().filter(|(.., link)| link.rate.is_some());
        let n4 = n4.map(|(number, ..)| *number).collect();
        let Kind::Other(name) = SMF else { return };
        let smf = [End::Some(SMF), End::Named(Name(name.to_owned()))];
        self.add_to_upfs(EventLimit::N4, smf, n4);

        let n6 = links(FaultInterface::N6);
        for server in file.servers() {
            let reached = n6
                .iter()
                .filter(|(_, upf, link)| link.rate.is_some() && file.is_connected(upf, &server));
            let reached = reached.map(|(number, ..)| *number).collect();
            let ends = [End::Some(Kind::Server), End::Named(server)];
            self.add_to_upfs(EventLimit::N6, ends, reached);
        }

        let n9 = links(FaultInterface::N9);
        for other in upfs.keys() {
            let reached = n9.iter().filter(|(_, upf, link)| {
                link.rate.is_some() && *upf != other && file.is_connected(upf, other)
            });
            let reached = reached.map(|(number, ..)| *number).collect();
            let ends = [End::Some(Kind::Upf), End::Named(other.clone())];
            self.add_to_upfs(EventLimit::N9, ends, reached);
        }

        let n3 = links(FaultInterface::N3);
        for (name, gnb) in &file.gnbs {
            let reached = n3.iter().filter(|(_, upf, link)| {
                gnb.n3_limits(*link).rate.is_some() && file.is_connected(upf, name)
            });
            let reached = reached.map(|(number, ..)| *number).collect();
            self.add_to_upfs(EventLimit::N3, ends_of_gnb(file, name), reached);
        }
    }

    fn add_to_upfs(
        &mut self,
        limit: EventLimit,
        others: impl IntoIterator<Item = End>,
        upfs: UpfSet,
    ) {
        for other in others {
            let known = self.to_upfs.entry((limit, other)).or_default();
            *known = known.or(upfs);
        }
    }

    fn add_steps(&mut self, file: &File) {
        let is_function = |name: &Name| file.function(name).is_some();
        for step in file.timeline.values() {
            match step.limit_change(is_function) {
                Some(change) => self.add_change(file, &change),
                None => self.is_unclear |= step.word() == ActionWord::ChangeLimits,
            }
        }
        for (name, waits) in file.functions_can_wait() {
            let kind = file.function(&name).map(End::Some);
            let ends: Vec<_> = kind.into_iter().chain([End::Named(name)]).collect();
            if waits.messages {
                self.add(EventLimit::Function, &ends, ANY);
            }
            if waits.packets {
                self.add(EventLimit::UserPlane, &ends, ANY);
            }
        }
    }

    /// A share is only of a limit that there is without the step.
    fn add_change(&mut self, file: &File, change: &LimitChange) {
        const fn is_new<T: Copy>(change: Option<NewLimit<T>>) -> bool {
            matches!(change, Some(NewLimit::Is(_)))
        }
        match change {
            LimitChange::Cell { gnb, change } => {
                let gnb = ends_of_gnb(file, gnb);
                for (limit, is_there) in [
                    (EventLimit::Downlink, is_new(change.downlink)),
                    (EventLimit::Uplink, is_new(change.uplink)),
                    (EventLimit::Phones, is_new(change.phones)),
                ] {
                    if is_there {
                        self.add(limit, &gnb, ANY);
                    }
                }
            }
            LimitChange::Links {
                interface,
                from,
                to,
                change,
            } => {
                let limit = match interface {
                    FaultInterface::N2 => EventLimit::N2,
                    FaultInterface::N3 => EventLimit::N3,
                    FaultInterface::N4 => EventLimit::N4,
                    FaultInterface::N6 => EventLimit::N6,
                    FaultInterface::N9 => EventLimit::N9,
                    FaultInterface::Xn => EventLimit::Xn,
                    // The others have no such rows.
                    _ => return,
                };
                let ends = |name: &Option<Name>| {
                    // A name that nothing has is a mistake of that step.
                    let known = name.as_ref();
                    let known = known.and_then(|name| Some((name, file.kind_of_event(name)?)));
                    known.map_or_else(
                        || ANY.to_vec(),
                        |(name, kind)| match kind {
                            Kind::Gnb => ends_of_gnb(file, name),
                            _ => vec![End::Some(kind), End::Named(name.clone())],
                        },
                    )
                };
                if is_new(change.rate) {
                    self.add(limit, &ends(from), &ends(to));
                }
            }
            LimitChange::Function { .. } => {}
        }
    }
}
