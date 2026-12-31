//! A core with its phones, and somebody who reads and changes some of the messages under way.
//!
//! So the input does not have to guess keys, numbers or the order of messages: everything
//! starts from a run that works. It is a list of steps, and each belongs to the next message.

use std::time::Duration;

use rusty_core_node::{NodeId, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Message, Simulation};
use rusty_core_sim::{Action, Hook, Interference, Nodes, Seed, Sending, Sim, Tampering};
use rusty_core_types::collections::BTreeMap;
use serde::{Deserialize, Serialize};

/// Two phones at two gNBs register, use a data session, lose it, come back, move and leave.
const SCENARIO: &str = include_str!("attack.yaml");
/// How often a flood repeats a message, each time with another number in it.
const FLOOD: u32 = 1000;
/// After so many floods, steps that ask for another do nothing, so that a run comes to its end.
const MAX_FLOODS: u32 = 5;
/// Changed messages can make nodes repeat things for ever, for example when a timer expires.
const MAX_INPUTS: usize = 50_000;

/// When the attacker stops. By then the scenario is over.
const ATTACK_END: Time = Time::from_nanos(60_000_000_000);
/// Then nodes have time to give up what they still wait for, such as the answers of strangers.
const END: Time = Time::from_nanos(180_000_000_000);

/// Which messages the attacker reaches.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Interface {
    /// To the AMF.
    N2,
    /// To the UPF.
    N3,
    /// To the UPF.
    N4,
}

/// The run without its attacker, ready to be copied for each input.
pub(crate) struct Core {
    nodes: BTreeMap<NodeId, AnyNode>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Attacker {
    interface: Interface,
    target: NodeId,
    /// What is left of the input, the next octet last.
    steps: Vec<u8>,
    floods: u32,
}

impl Core {
    /// `change` can set up a node differently.
    pub(crate) fn new(change: impl Fn(AnyNode) -> AnyNode) -> Self {
        let scenario = Scenario::parse(SCENARIO).expect("the scenario is right");
        let simulation = Simulation::new(&scenario).expect("the scenario is possible");
        Self {
            nodes: simulation
                .sim
                .nodes()
                .map(|(id, node)| (id, change(node.clone())))
                .collect(),
        }
    }

    /// Plays the run until some time after the attack, with a check of the attacked node after
    /// each input. Some things have to be checked on the way, because honest nodes help to clean
    /// up. Afterwards, returns the state of the node that was attacked, or `None` if the run did
    /// not come to its end.
    /// Then the node may still wait for answers under way.
    pub(crate) fn attack(
        &self,
        target: NodeId,
        interface: Interface,
        steps: &[u8],
        check: impl Fn(&AnyNode),
    ) -> Option<AnyNode> {
        let attacker = Attacker {
            interface,
            target,
            steps: steps.iter().rev().copied().collect(),
            floods: 0,
        };
        let mut sim: Sim<AnyNode, Attacker, Seed> = Sim::with_hook(1, attacker);
        for (id, node) in &self.nodes {
            sim.insert(*id, node.clone(), Time::ZERO)
                .expect("each node is there once");
        }
        for _ in 0..MAX_INPUTS {
            if sim.next_time().is_none_or(|time| time > END) || !sim.step(&mut ()) {
                return sim.node(target).cloned();
            }
            check(sim.node(target).expect("it was inserted"));
        }
        None
    }
}

impl Attacker {
    fn octet(&mut self) -> u8 {
        // Without input, nothing happens to the message.
        self.steps.pop().unwrap_or_default()
    }

    /// Changes octets of the message: some at a place in it, or all that follow.
    fn changed(&mut self, mut octets: Vec<u8>) -> Vec<u8> {
        let place = usize::from(self.octet()).min(octets.len());
        let kind = self.octet();
        let new: Vec<u8> = (0..kind >> 2).map(|_| self.octet()).collect();
        let end = (place + new.len()).min(octets.len());
        match kind & 3 {
            0 => drop(octets.splice(place..end, new)),
            1 => drop(octets.splice(place..place, new)),
            2 => {
                octets.truncate(place);
                octets.extend(new);
            }
            _ => octets = new,
        }
        octets
    }
}

/// The octets of a message on this interface.
fn octets_of(interface: Interface, message: &Message) -> Option<&[u8]> {
    match (interface, message) {
        (Interface::N2, Message::N2(octets)) => Some(octets),
        (Interface::N3, Message::N3(datagram)) => Some(&datagram.octets),
        (Interface::N4, Message::N4(datagram)) => Some(&datagram.0),
        _ => None,
    }
}

/// The same message with other octets.
fn with_octets(message: &Message, octets: Vec<u8>) -> Message {
    let mut message = message.clone();
    match &mut message {
        Message::N2(old) => *old = octets,
        Message::N3(datagram) => datagram.octets = octets,
        Message::N4(datagram) => datagram.0 = octets,
        _ => {}
    }
    message
}

impl Hook<AnyNode> for Attacker {
    fn sending(&mut self, sending: &Sending<'_, Message>) -> Vec<Interference<Message>> {
        let Some(octets) = octets_of(self.interface, sending.message) else {
            return Vec::new();
        };
        if sending.to != self.target || sending.now >= ATTACK_END {
            return Vec::new();
        }
        let octets = octets.to_vec();
        let copy = Tampering::Duplicate(Duration::ZERO);
        let tampering = match self.octet() % 8 {
            1 => vec![Tampering::Drop],
            2 => vec![copy],
            3 => vec![Tampering::Delay(Duration::from_millis(
                u64::from(self.octet()) * 100,
            ))],
            4 | 5 => {
                let changed = self.changed(octets);
                vec![Tampering::Replace(with_octets(sending.message, changed))]
            }
            // The right one arrives too.
            6 => {
                let changed = self.changed(octets);
                vec![
                    copy,
                    Tampering::Replace(with_octets(sending.message, changed)),
                ]
            }
            7 if self.floods < MAX_FLOODS => {
                self.floods += 1;
                let changed = self.changed(octets);
                let place = usize::from(self.octet()) % changed.len().max(1);
                (0..FLOOD)
                    .flat_map(|number| {
                        let mut octets = changed.clone();
                        for (octet, change) in octets
                            .iter_mut()
                            .skip(place)
                            .zip(number.to_be_bytes().into_iter().skip(2))
                        {
                            *octet ^= change;
                        }
                        [
                            Tampering::Replace(with_octets(sending.message, octets)),
                            copy.clone(),
                        ]
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        tampering
            .into_iter()
            .map(|tampering| Interference {
                fault: 0,
                tampering,
            })
            .collect()
    }

    fn next_time(&self) -> Option<Time> {
        None
    }

    fn act(&mut self, _: Time, _: &dyn Nodes<AnyNode>) -> Option<Action<AnyNode>> {
        None
    }
}
