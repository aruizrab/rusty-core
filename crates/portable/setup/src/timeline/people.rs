//! Who does a step.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::Ipv4Addr;

use rusty_core_node::{NodeId, Time};
use rusty_core_scenario::{Mix, Name, Part, ProfileName, chance};
use rusty_core_sim::Nodes;
use serde::{Deserialize, Serialize};

use crate::{AnyNode, SetupError, simulation::Identity, user_plane::HOST};

/// Something about each of many phones.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ByPhone<T>(BTreeMap<NodeId, About<T>>);

/// What steps can choose phones by.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Kinds {
    /// The profile of each phone with one.
    pub(crate) profiles: ByPhone<ProfileName>,
    /// The contract of each phone with one.
    pub(crate) contracts: ByPhone<Name>,
    /// The contracts with which phones pay.
    pub(crate) paid: BTreeSet<Name>,
}

impl Kinds {
    pub(super) fn extend(&mut self, more: Self) {
        self.profiles.extend(more.profiles);
        self.contracts.extend(more.contracts);
        self.paid.extend(more.paid);
    }

    /// Whether the CHF charges this phone.
    pub(super) fn pays(&self, phone: NodeId) -> bool {
        // Most runs have no such contract.
        !self.paid.is_empty()
            && (self.contracts.get(phone)).is_some_and(|contract| self.paid.contains(contract))
    }
}

/// Something about phones whose numbers follow each other, such as all of a group.
#[derive(Clone, Serialize, Deserialize)]
struct About<T> {
    count: u32,
    mix: Mix,
    /// For each portion of the mix, unless there is nothing to say.
    portions: Vec<Option<T>>,
}

/// Nodes whose numbers follow each other.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Row {
    pub(crate) first: NodeId,
    pub(crate) count: u32,
}

/// Finds what a scenario names.
pub(crate) struct Directory {
    /// Everybody with a name of their own in the scenario, and all groups.
    pub(crate) names: BTreeMap<Name, Row>,
    /// All phones, first the listed ones and then the groups, each in the order of their names.
    pub(crate) phones: Vec<Row>,
    /// The addresses of the hosts in the data network.
    pub(crate) hosts: BTreeMap<String, Ipv4Addr>,
}

/// Those who can do a step, and how to choose among them.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Choice {
    /// No node is in it twice.
    of: Vec<Row>,
    /// Only phones with one of these profiles, if there are any here.
    profiles: BTreeSet<ProfileName>,
    /// Only phones with one of these contracts, if there are any here.
    contracts: BTreeSet<Name>,
    /// Only phones that use one of these gNBs, if there are any here.
    at_gnb: BTreeSet<NodeId>,
    /// Only those who have begun the step with this number.
    pub(super) step: Option<u32>,
    /// Only those who have not begun the step with this number.
    pub(super) except: Option<u32>,
    part: Option<Part>,
}

/// What a random number is for: which step, and the seed.
#[derive(Clone, Copy)]
pub(super) struct Dice<'a> {
    pub(super) seed: u64,
    pub(super) step: &'a str,
}

impl Dice<'_> {
    pub(super) fn bits(self, what: impl fmt::Display, node: NodeId) -> u64 {
        chance::bits(&self.purpose(what), self.seed, &Identity(node))
    }

    /// Steps have no slash in their name, so this is different for each purpose.
    pub(super) fn purpose(self, what: impl fmt::Display) -> String {
        format!("step {}/{what}", self.step)
    }
}

impl Row {
    pub(crate) const fn one(node: NodeId) -> Self {
        Self {
            first: node,
            count: 1,
        }
    }

    /// The node with this position, from 0.
    pub(crate) const fn node(self, index: u32) -> NodeId {
        let first = self.first.as_u64();
        node(first.saturating_add(index as u64))
    }

    pub(crate) fn has(self, node: NodeId) -> bool {
        (self.first..=self.node(self.count.saturating_sub(1))).contains(&node)
    }

    fn nodes(self) -> impl Iterator<Item = NodeId> {
        (0..self.count).map(move |index| self.node(index))
    }
}

/// The reverse of [`NodeId::as_u64`].
const fn node(number: u64) -> NodeId {
    // Both parts fit exactly.
    NodeId::new((number >> 32) as u32, (number & 0xffff_ffff) as u32)
}

impl<T> Default for ByPhone<T> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<T> ByPhone<T> {
    pub(crate) fn insert(&mut self, row: Row, about: T) {
        self.insert_mixed(row, Mix::default(), vec![Some(about)]);
    }

    /// What there is about each portion of this mix.
    pub(crate) fn insert_mixed(&mut self, row: Row, mix: Mix, portions: Vec<Option<T>>) {
        if portions.iter().any(Option::is_some) {
            let about = About {
                count: row.count,
                mix,
                portions,
            };
            self.0.insert(row.first, about);
        }
    }

    pub(crate) fn get(&self, node: NodeId) -> Option<&T> {
        let (first, about) = self.0.range(..=node).next_back()?;
        let position = u32::try_from(node.as_u64() - first.as_u64()).ok()?;
        let position = Some(position).filter(|position| *position < about.count)?;
        about.portions.get(about.mix.portion(position))?.as_ref()
    }

    pub(crate) fn extend(&mut self, more: Self) {
        self.0.extend(more.0);
    }
}

impl Directory {
    pub(crate) fn find(&self, name: &Name) -> Result<Row, SetupError> {
        if let Some(row) = self.names.get(name) {
            return Ok(*row);
        }
        let (group, number) = name.as_phone_of_group().ok_or(SetupError::UnknownName)?;
        let group = self.names.get(&group);
        let group = group.filter(|group| number <= group.count);
        let index = number.checked_sub(1).ok_or(SetupError::UnknownName)?;
        Ok(Row::one(group.ok_or(SetupError::UnknownName)?.node(index)))
    }

    /// The one node with this name.
    pub(crate) fn node(&self, name: &Name) -> Result<NodeId, SetupError> {
        self.find(name).map(|row| row.first)
    }

    /// The address of the host with this name, or of the one that is always there.
    pub(crate) fn host(&self, name: Option<&Name>) -> Result<Ipv4Addr, SetupError> {
        let host = name.map_or(Some(&HOST), |name| self.hosts.get(name.as_str()));
        host.copied().ok_or(SetupError::UnknownName)
    }
}

impl Choice {
    /// `number` finds the number of a step.
    pub(super) fn new(
        who: &rusty_core_scenario::Who,
        directory: &Directory,
        number: impl Fn(&Name) -> Option<u32>,
    ) -> Result<Self, SetupError> {
        let of = if who.of.is_empty() {
            directory.phones.clone()
        } else {
            let of = who.of.iter().map(|name| directory.find(name));
            of.collect::<Result<_, _>>()?
        };
        let at_gnb = who.at_gnb.iter().map(|name| directory.node(name));
        let step = |name: &Option<Name>| {
            let number = name.as_ref().map(&number);
            number.map(|number| number.ok_or(SetupError::UnknownName))
        };
        Ok(Self {
            of,
            profiles: who.profiles.iter().cloned().collect(),
            contracts: who.contracts.iter().cloned().collect(),
            at_gnb: at_gnb.collect::<Result<_, _>>()?,
            step: step(&who.step).transpose()?,
            except: step(&who.except).transpose()?,
            part: who.part,
        })
    }

    /// The function that does what only this function can do.
    pub(super) fn only(node: NodeId) -> Self {
        Self {
            of: vec![Row::one(node)],
            ..Self::default()
        }
    }

    /// The first of those who can do it.
    pub(super) fn first(&self) -> Option<NodeId> {
        self.of.first().map(|row| row.first)
    }

    /// Whether this node can be among them.
    pub(super) fn can_have(&self, node: NodeId) -> bool {
        self.of.iter().any(|row| row.has(node))
    }

    /// All with one of the profiles and one of the contracts.
    fn fitting(&self, kinds: &Kinds) -> impl Iterator<Item = NodeId> {
        let all = self.of.iter().flat_map(|row| row.nodes());
        all.filter(|&node| {
            fn is_in<T: Ord>(wanted: &BTreeSet<T>, own: Option<&T>) -> bool {
                wanted.is_empty() || own.is_some_and(|own| wanted.contains(own))
            }
            is_in(&self.profiles, kinds.profiles.get(node))
                && is_in(&self.contracts, kinds.contracts.get(node))
        })
    }

    /// All who can be among them, whatever happens in the run.
    pub(super) fn all_possible(&self, dice: Dice<'_>, kinds: &Kinds) -> Vec<NodeId> {
        let depends = !self.at_gnb.is_empty() || self.step.is_some() || self.except.is_some();
        let all = self.fitting(kinds).collect();
        match self.part {
            // Who else is there decides who is among so many.
            Some(Part::Count(_)) if depends => all,
            part => take(all, part, dice),
        }
    }

    /// Those who do the step now, in the order in which they would queue. `begun` has those who
    /// have begun each step that a choice names. If `among` is there, only these can do it.
    pub(super) fn choose(
        &self,
        dice: Dice<'_>,
        among: Option<&BTreeMap<NodeId, Time>>,
        begun: &BTreeMap<u32, BTreeSet<NodeId>>,
        kinds: &Kinds,
        nodes: &dyn Nodes<AnyNode>,
    ) -> Vec<NodeId> {
        let has_begun = |step: Option<u32>, node| {
            step.map(|step| begun.get(&step).is_some_and(|them| them.contains(&node)))
        };
        let uses_gnb = |node| match nodes.node(node) {
            Some(AnyNode::Phone(phone)) => {
                phone.is_registered() && self.at_gnb.contains(&phone.gnb())
            }
            _ => false,
        };
        let fitting = self.fitting(kinds).filter(|&node| {
            among.is_none_or(|among| among.contains_key(&node))
                && has_begun(self.step, node) != Some(false)
                && has_begun(self.except, node) != Some(true)
                && (self.at_gnb.is_empty() || uses_gnb(node))
        });
        take(fitting.collect(), self.part, dice)
    }
}

/// The part of these nodes that the seed chooses, in the same order.
fn take(mut nodes: Vec<NodeId>, part: Option<Part>, dice: Dice<'_>) -> Vec<NodeId> {
    match part {
        None => {}
        Some(Part::Share(percent)) => {
            nodes.retain(|&node| chance::is_in_share(percent, dice.bits("who", node)));
        }
        Some(Part::Count(count)) => {
            let ranked = ranked(&nodes, dice, "who");
            let chosen: BTreeSet<_> = first(ranked, count).collect();
            nodes.retain(|node| chosen.contains(node));
        }
    }
    nodes
}

/// Puts these nodes into parts that follow each other. `until` says how many are in each part and
/// all before it. Whoever is in none is left out.
pub(super) fn divide(nodes: &[NodeId], until: &[Part], dice: Dice<'_>) -> Vec<Vec<NodeId>> {
    let ranks = if until.iter().any(|part| matches!(part, Part::Count(_))) {
        let ranked = ranked(nodes, dice, "stage").into_iter().zip(0..);
        ranked.map(|((_, node), rank)| (node, rank)).collect()
    } else {
        BTreeMap::<_, u32>::new()
    };
    let mut parts = vec![Vec::new(); until.len()];
    for &node in nodes {
        let bits = dice.bits("stage", node);
        let is_in = |part: &Part| match *part {
            Part::Share(percent) => chance::is_in_share(percent, bits),
            Part::Count(count) => ranks.get(&node).is_some_and(|rank| *rank < count),
        };
        let part = until.iter().position(is_in);
        if let Some(part) = part.and_then(|part| parts.get_mut(part)) {
            part.push(node);
        }
    }
    parts
}

/// In the order in which an exact number of them is chosen.
fn ranked(nodes: &[NodeId], dice: Dice<'_>, what: &str) -> Vec<(u64, NodeId)> {
    let ranked = nodes.iter().map(|&node| (dice.bits(what, node), node));
    let mut ranked: Vec<_> = ranked.collect();
    ranked.sort_unstable();
    ranked
}

fn first(ranked: Vec<(u64, NodeId)>, count: u32) -> impl Iterator<Item = NodeId> {
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    ranked.into_iter().take(count).map(|(_, node)| node)
}
