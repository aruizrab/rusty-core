//! Does to messages what the steps of a scenario say.

use std::time::Duration;

use rusty_core_codec::damage::damage;
use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_node::NodeId;
use rusty_core_scenario::{FaultInterface, MessageEffect, MessageFault, Name, Scenario, What};
use rusty_core_sim::{Interference, RandomStream, Sending, Tampering};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Message, SetupError};

/// The random streams of faults are in the upper half of the groups, where no node is.
const FIRST_GROUP: u32 = 1 << 31;

/// Makes the steps of a scenario strike messages. It is saved with the run.
///
/// The number of a fault is the one of its step. If several strike one message, they do so in this
/// order.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Faults(Vec<OnMessages>);

/// A fault that strikes messages.
#[derive(Clone, Serialize, Deserialize)]
struct OnMessages {
    number: u32,
    interface: FaultInterface,
    from: Option<NodeId>,
    to: Option<NodeId>,
    /// Whether it strikes messages now.
    is_on: bool,
    /// In percent.
    chance: u8,
    /// How many messages it lets pass before it strikes one, and how many it can strike. Any
    /// number if absent.
    each_time: (u32, Option<u32>),
    /// What is left of that.
    skip: u32,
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

impl Faults {
    /// Prepares the steps of a scenario that strike messages. The first step has the number
    /// `first`.
    ///
    /// # Errors
    ///
    /// If a name belongs to no node.
    pub(crate) fn new(
        scenario: &Scenario,
        first: u32,
        find: impl Fn(&Name) -> Result<NodeId, SetupError>,
    ) -> Result<Self, SetupError> {
        let mut all = Vec::new();
        for ((name, step), number) in scenario.timeline.iter().zip(first..) {
            let What::Messages(fault) = &step.what else {
                continue;
            };
            let ends = [&fault.from, &fault.to];
            let [from, to] = ends.map(|end| end.as_ref().map(&find).transpose());
            let random = random_streams(scenario.seed, name);
            all.push(OnMessages::new(fault, number, [from?, to?], random));
        }
        Ok(Self(all))
    }

    /// Adds those of steps that are added while the run goes on.
    pub(crate) fn add(&mut self, new: Self) {
        self.0.extend(new.0);
    }

    /// The step with this number begins or repeats.
    pub(crate) fn start(&mut self, number: u32) {
        if let Some(fault) = self.of_step(number) {
            fault.is_on = true;
            (fault.skip, fault.left) = fault.each_time;
        }
    }

    /// The step is undone.
    pub(crate) fn stop(&mut self, number: u32) {
        if let Some(fault) = self.of_step(number) {
            fault.is_on = false;
        }
    }

    /// The numbers of the steps that strike messages now.
    pub(crate) fn that_strike(&self) -> impl Iterator<Item = u32> {
        let faults = self.0.iter().filter(|fault| fault.is_on);
        faults.map(|fault| fault.number)
    }

    fn of_step(&mut self, number: u32) -> Option<&mut OnMessages> {
        let mut faults = self.0.iter_mut();
        faults.find(|fault| fault.number == number)
    }

    /// What happens to this message.
    pub(crate) fn sending(&mut self, sending: &Sending<'_, Message>) -> Vec<Interference<Message>> {
        let mut interferences = Vec::new();
        // Set once a fault has changed the message, for those after it.
        let mut changed = None;
        let mut is_dropped = false;
        for fault in &mut self.0 {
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
        [from, to]: [Option<NodeId>; 2],
        [chances, content]: [RandomStream; 2],
    ) -> Self {
        Self {
            number,
            interface: fault.interface,
            from,
            to,
            is_on: false,
            chance: fault.chance,
            each_time: (fault.skip.unwrap_or(0), fault.count),
            skip: 0,
            left: None,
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
        let strikes = self.is_on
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

/// Where a message is. `None` for commands and for what tells a node about a lost association or
/// a phone that listens or is silent, because no network carries them.
const fn interface(message: &Message) -> Option<FaultInterface> {
    Some(match message {
        Message::Uplink(
            Uplink::Listen(_)
            | Uplink::StopListening(_)
            | Uplink::ListenForCall(_)
            | Uplink::StopListeningForCall(_)
            | Uplink::Silence,
        )
        | Message::Downlink(Downlink::Silence | Downlink::Signal)
        // No node sends these.
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_) => return None,
        Message::Uplink(_) | Message::Downlink(_) => FaultInterface::Radio,
        Message::N2(_) => FaultInterface::N2,
        Message::N3(_) => FaultInterface::N3,
        Message::N9(_) => FaultInterface::N9,
        Message::Xn(_) | Message::XnU(_) => FaultInterface::Xn,
        Message::N4(_) => FaultInterface::N4,
        Message::N6(_) => FaultInterface::N6,
        Message::Namf(_)
        | Message::Nausf(_)
        | Message::Neir(_)
        | Message::Nnsacf(_)
        | Message::Nnssf(_)
        | Message::Npcf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_) => FaultInterface::Sbi,
        Message::N2Lost
        | Message::Overloaded(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_) => {
            return None;
        }
    })
}

/// The octets of a message that a fault can change. What stands for RRC has none, but the NAS
/// message or packet inside does.
const fn octets(message: &mut Message) -> Option<&mut Vec<u8>> {
    match message {
        Message::N2(octets) | Message::Xn(octets) => Some(octets),
        Message::N3(datagram) | Message::N9(datagram) | Message::XnU(datagram) => {
            Some(&mut datagram.octets)
        }
        Message::N4(datagram) => Some(&mut datagram.0),
        Message::N6(packet)
        | Message::Uplink(Uplink::Data { packet, .. })
        | Message::Downlink(Downlink::Data { packet, .. }) => Some(&mut packet.octets),
        Message::Uplink(Uplink::Connect { nas, .. } | Uplink::Nas(nas))
        | Message::Downlink(Downlink::Nas(nas)) => Some(&mut nas.0),
        Message::Uplink(
            Uplink::HearsBetter(_)
            | Uplink::HearsSecond { .. }
            | Uplink::Arrive { .. }
            | Uplink::UsesSecond { .. }
            | Uplink::LostSecond { .. }
            | Uplink::Listen(_)
            | Uplink::Resume { .. }
            | Uplink::ListenForCall(_)
            | Uplink::StopListeningForCall(_)
            | Uplink::StopListening(_)
            | Uplink::Silence
            | Uplink::Release,
        )
        | Message::Downlink(
            Downlink::Heard(_)
            | Downlink::Reject { .. }
            | Downlink::SessionReady { .. }
            | Downlink::SessionReleased { .. }
            | Downlink::HandOver { .. }
            | Downlink::NewKey(_)
            | Downlink::Arrived
            | Downlink::UseSecond { .. }
            | Downlink::SecondServes(_)
            | Downlink::LeaveSecond
            | Downlink::Silence
            | Downlink::Signal
            | Downlink::Page(_)
            | Downlink::Rest { .. }
            | Downlink::CallResting(_)
            | Downlink::Resumed
            | Downlink::CannotResume
            | Downlink::Release
            | Downlink::NoConnection,
        )
        | Message::N2Lost
        | Message::Overloaded(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_)
        | Message::Namf(_)
        | Message::Nausf(_)
        | Message::Neir(_)
        | Message::Nnsacf(_)
        | Message::Nnssf(_)
        | Message::Npcf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_) => None,
    }
}
