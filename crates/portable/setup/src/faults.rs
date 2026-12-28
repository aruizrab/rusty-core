//! Injects the faults of a scenario.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    mem,
    time::Duration,
};

use rusty_core_codec::damage::damage;
use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_node::{EventId, NodeId, Time};
use rusty_core_scenario::{Fault, FaultInterface, FaultKind, MessageEffect, MessageFault, Name};
use rusty_core_sim::{Action, Hook, Incident, Interference, RandomStream, Sending, Sim, Tampering};
use rusty_core_types::Supi;
use rusty_core_udm::Subscriber;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{AnyNode, Between, Message, SetupError};

/// The random streams of faults are in the upper half of the groups, where no node is.
const FIRST_GROUP: u32 = 1 << 31;

/// Makes the faults of a scenario happen. It is saved with the run.
///
/// The number of a fault is its place among the names of all faults in alphabetical order. Those
/// that are added later come after them. If several strike one message, they do so in this order.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Faults {
    on_messages: Vec<OnMessages>,
    /// What happens to nodes, the next one last.
    on_nodes: Vec<OnNode>,
}

/// A fault that strikes messages.
#[derive(Clone, Serialize, Deserialize)]
struct OnMessages {
    number: u32,
    interface: FaultInterface,
    from: Option<NodeId>,
    to: Option<NodeId>,
    start: Time,
    /// From this moment on, nothing happens any more.
    end: Time,
    /// In percent.
    chance: u8,
    /// How many messages it still lets pass before it strikes one.
    skip: u32,
    /// How many messages it can still strike. Any number if absent.
    left: Option<u32>,
    effect: Effect,
    /// Decides which messages it strikes.
    chances: RandomStream,
    /// Decides how they change. It is apart, because how much of it a message takes depends on
    /// what other faults did to that message.
    content: RandomStream,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Effect {
    Drop,
    Delay(Duration),
    Change,
    Duplicate(Duration),
}

/// Something that happens to a node once.
#[derive(Clone, Serialize, Deserialize)]
struct OnNode {
    number: u32,
    /// What added the fault, if somebody did while the run went on.
    cause: Option<EventId>,
    at: Time,
    node: NodeId,
    event: NodeEvent,
}

#[derive(Clone, Serialize, Deserialize)]
enum NodeEvent {
    /// It starts again from this state.
    Restart(Box<AnyNode>),
    /// The association between this gNB and the AMF is lost.
    Disconnect {
        amf: NodeId,
        /// Whether the AMF learns of it, and not only the gNB. An AMF that restarts at the same
        /// time does not, because its new life never had this association.
        tells_amf: bool,
    },
}

impl Faults {
    /// Prepares the faults for a run in which every node is as it starts. Their numbers go on
    /// after the first `known` ones.
    ///
    /// # Errors
    ///
    /// If a name belongs to no node.
    pub(crate) fn new(
        faults: &BTreeMap<Name, Fault>,
        seed: u64,
        sim: &Sim<AnyNode, Between>,
        names: &BTreeMap<NodeId, String>,
        amf: NodeId,
        known: u32,
    ) -> Result<Self, SetupError> {
        let nodes: BTreeMap<&str, NodeId> = if faults.is_empty() {
            BTreeMap::new()
        } else {
            names
                .iter()
                .map(|(id, name)| (name.as_str(), *id))
                .collect()
        };
        let find = |name: &Name| {
            let node = nodes.get(name.as_str());
            node.copied().ok_or(SetupError::UnknownName)
        };
        let cut = || NodeEvent::Disconnect {
            amf,
            tells_amf: true,
        };
        let mut all = Self::default();
        for ((name, fault), number) in faults.iter().zip(known..) {
            let at = Time::ZERO.after(fault.at);
            match &fault.kind {
                FaultKind::Messages(fault) => {
                    let ends = [&fault.from, &fault.to];
                    let [from, to] = ends.map(|end| end.as_ref().map(find).transpose());
                    let random = random_streams(seed, name);
                    let ends = [from?, to?];
                    let fault = OnMessages::new(fault, number, at, ends, random);
                    all.on_messages.push(fault);
                }
                FaultKind::Restart(node) => {
                    let node = find(node)?;
                    let state = sim.node(node).ok_or(SetupError::UnknownName)?.clone();
                    if node == amf {
                        // Nothing is left of its associations.
                        for (gnb, _) in sim.nodes().filter(|(_, node)| is_gnb(node)) {
                            all.on_nodes.push(OnNode {
                                number,
                                cause: None,
                                at,
                                node: gnb,
                                event: cut(),
                            });
                        }
                    }
                    let event = NodeEvent::Restart(Box::new(state));
                    all.on_nodes.push(OnNode {
                        number,
                        cause: None,
                        at,
                        node,
                        event,
                    });
                }
                FaultKind::Disconnect(gnb) => all.on_nodes.push(OnNode {
                    number,
                    cause: None,
                    at,
                    node: find(gnb)?,
                    event: cut(),
                }),
            }
        }
        // Those at the same time keep their order.
        all.on_nodes.reverse();
        all.sort();
        Ok(all)
    }

    /// Adds faults while the run goes on, because of an event. Those that it has already come
    /// first.
    pub(crate) fn add(&mut self, new: Self, cause: EventId) {
        self.on_messages.extend(new.on_messages);
        let cause = Some(cause);
        let new = new.on_nodes.into_iter();
        let new = new.map(|event| OnNode { cause, ..event }).collect();
        let known = mem::replace(&mut self.on_nodes, new);
        self.on_nodes.extend(known);
        self.sort();
    }

    /// Lets a UDM know them that is still to restart.
    pub(crate) fn add_subscribers(&mut self, subscribers: &BTreeMap<Supi, Subscriber>) {
        for event in &mut self.on_nodes {
            if let NodeEvent::Restart(state) = &mut event.event
                && let AnyNode::Udm(udm) = &mut **state
            {
                udm.add_subscribers(subscribers.clone());
            }
        }
    }

    fn sort(&mut self) {
        self.on_nodes.sort_by_key(|event| Reverse(event.at));
        // An AMF that restarts does not hear of the associations that are cut at that time,
        // also not of those that other faults cut.
        let restarts = self.on_nodes.iter().filter_map(|event| {
            matches!(&event.event, NodeEvent::Restart(state) if matches!(**state, AnyNode::Amf(_)))
                .then_some(event.at)
        });
        let restarts: BTreeSet<_> = restarts.collect();
        for event in &mut self.on_nodes {
            if let NodeEvent::Disconnect { tells_amf, .. } = &mut event.event {
                *tells_amf = !restarts.contains(&event.at);
            }
        }
    }
}

const fn is_gnb(node: &AnyNode) -> bool {
    matches!(node, AnyNode::Gnb(_))
}

/// They depend only on the seed and the name, so that a fault does the same whatever others
/// there are.
fn random_streams(seed: u64, name: &Name) -> [RandomStream; 2] {
    let hash = Sha256::digest(name.as_str());
    let number = |at| u32::from_be_bytes(std::array::from_fn(|i| hash[at + i]));
    [0, 8].map(|at| RandomStream::new(seed, NodeId::new(number(at) | FIRST_GROUP, number(at + 4))))
}

impl OnMessages {
    fn new(
        fault: &MessageFault,
        number: u32,
        start: Time,
        [from, to]: [Option<NodeId>; 2],
        [chances, content]: [RandomStream; 2],
    ) -> Self {
        Self {
            number,
            interface: fault.interface,
            from,
            to,
            start,
            end: Time::ZERO.after(fault.until),
            chance: fault.chance,
            skip: fault.skip.unwrap_or(0),
            left: fault.count,
            effect: match fault.effect {
                MessageEffect::Drop => Effect::Drop,
                MessageEffect::Delay(by) => Effect::Delay(by),
                MessageEffect::Change => Effect::Change,
                MessageEffect::Duplicate(by) => Effect::Duplicate(by),
            },
            chances,
            content,
        }
    }

    /// Whether it strikes this message, which then counts as one of the most that it strikes.
    /// It has to be asked about every message, also about one that another fault dropped. Else
    /// that fault would change which messages this one strikes later.
    fn strikes(&mut self, sending: &Sending<'_, Message>) -> bool {
        let is = |wanted: Option<NodeId>, node| wanted.is_none_or(|wanted| wanted == node);
        let strikes = (self.start..self.end).contains(&sending.now)
            && self.left != Some(0)
            && is(self.from, sending.from)
            && is(self.to, sending.to)
            && interface(sending.message) == Some(self.interface)
            && self.chances.below(100) < u64::from(self.chance)
            && (!matches!(self.effect, Effect::Change)
                || octets(&mut sending.message.clone()).is_some());
        if strikes && self.skip > 0 {
            self.skip -= 1;
            return false;
        }
        if strikes && let Some(left) = &mut self.left {
            *left -= 1;
        }
        strikes
    }

    /// `None` if there is nothing in the message that it could change.
    fn tamper(&mut self, message: &Message) -> Option<Tampering<Message>> {
        Some(match self.effect {
            Effect::Drop => Tampering::Drop,
            Effect::Delay(by) => Tampering::Delay(by),
            Effect::Duplicate(after) => Tampering::Duplicate(after),
            Effect::Change => {
                let mut changed = message.clone();
                damage(octets(&mut changed)?, &mut |bound| {
                    self.content.below(bound)
                });
                Tampering::Replace(changed)
            }
        })
    }
}

impl Hook<AnyNode> for Faults {
    fn sending(&mut self, sending: &Sending<'_, Message>) -> Vec<Interference<Message>> {
        let mut interferences = Vec::new();
        // Set once a fault has changed the message, for those after it.
        let mut changed = None;
        let mut is_dropped = false;
        for fault in &mut self.on_messages {
            if !fault.strikes(sending) || is_dropped {
                continue;
            }
            let message = changed.as_ref().unwrap_or(sending.message);
            let Some(tampering) = fault.tamper(message) else {
                continue;
            };
            if let Tampering::Replace(message) = &tampering {
                changed = Some(message.clone());
            }
            is_dropped = tampering == Tampering::Drop;
            let fault = fault.number;
            interferences.push(Interference { fault, tampering });
        }
        interferences
    }

    fn next_time(&self) -> Option<Time> {
        self.on_nodes.last().map(|event| event.at)
    }

    fn act(&mut self, _: Time) -> Option<Action<AnyNode>> {
        let OnNode {
            number,
            cause,
            node,
            event,
            ..
        } = self.on_nodes.pop()?;
        let event = match event {
            NodeEvent::Restart(state) => Incident::Restart(*state),
            NodeEvent::Disconnect { amf, tells_amf } => Incident::Disconnect {
                from: amf,
                tells_other: tells_amf,
                notice: Message::N2Lost,
            },
        };
        Some(Action {
            fault: number,
            cause,
            node,
            event,
        })
    }
}

/// Where a message is. `None` for commands and for what tells a node about a lost association or
/// a phone that listens, because no network carries them.
const fn interface(message: &Message) -> Option<FaultInterface> {
    Some(match message {
        Message::Uplink(Uplink::Listen(_) | Uplink::StopListening(_)) => return None,
        Message::Uplink(_) | Message::Downlink(_) => FaultInterface::Radio,
        Message::N2(_) => FaultInterface::N2,
        Message::N3(_) => FaultInterface::N3,
        Message::Xn(_) | Message::XnU(_) => FaultInterface::Xn,
        Message::N4(_) => FaultInterface::N4,
        Message::N6(_) => FaultInterface::N6,
        Message::Namf(_)
        | Message::Nausf(_)
        | Message::Nnssf(_)
        | Message::Npcf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_) => FaultInterface::Sbi,
        Message::N2Lost
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_)
        | Message::Change(_) => {
            return None;
        }
    })
}

/// The octets of a message that a fault can change. What stands for RRC has none, but the NAS
/// message or packet inside does.
const fn octets(message: &mut Message) -> Option<&mut Vec<u8>> {
    match message {
        Message::N2(octets) | Message::Xn(octets) => Some(octets),
        Message::N3(datagram) | Message::XnU(datagram) => Some(&mut datagram.octets),
        Message::N4(datagram) => Some(&mut datagram.0),
        Message::N6(packet)
        | Message::Uplink(Uplink::Data { packet, .. })
        | Message::Downlink(Downlink::Data { packet, .. }) => Some(&mut packet.octets),
        Message::Uplink(Uplink::Connect { nas, .. } | Uplink::Nas(nas))
        | Message::Downlink(Downlink::Nas(nas)) => Some(&mut nas.0),
        Message::Uplink(
            Uplink::HearsBetter(_)
            | Uplink::Arrive(_)
            | Uplink::Listen(_)
            | Uplink::StopListening(_)
            | Uplink::Release,
        )
        | Message::Downlink(
            Downlink::Reject
            | Downlink::SessionReady { .. }
            | Downlink::HandOver { .. }
            | Downlink::Arrived
            | Downlink::Page(_)
            | Downlink::Release
            | Downlink::NoConnection,
        )
        | Message::N2Lost
        | Message::Namf(_)
        | Message::Nausf(_)
        | Message::Nnssf(_)
        | Message::Npcf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_)
        | Message::Change(_) => None,
    }
}
