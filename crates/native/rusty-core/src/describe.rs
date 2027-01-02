//! What to tell a person about an event.
//!
//! Of a message, this shows only its name and length.

// Whoever adds an event has to find words for it. The debug text would show what is inside.
#![warn(clippy::wildcard_enum_match_arm)]

use std::fmt;
use std::net::Ipv6Addr;
use std::num::NonZeroU64;

use rusty_core_amf as amf;
use rusty_core_ausf as ausf;
use rusty_core_codec::{
    gtpu,
    nas::{
        RefusedSlice, SliceRefusal,
        sm::{FlowDescription, PduAddress},
    },
    ngap,
    pfcp::{self, FailedRuleId, delivery::Datagram},
    rate,
    sbi::{
        Response, namf, nausf,
        neir::{self, EquipmentStatus},
        nnsacf, nnssf, npcf, nsmf, nudm,
    },
    session::{Ambr, BitRate, Protected, Protection, SessionType, TrafficProtection},
    traffic::{Amount, IpPacket},
    xnap,
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_data_network as data_network;
use rusty_core_eir as eir;
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, FaultEffect, NodeId};
use rusty_core_nsacf as nsacf;
use rusty_core_nssf as nssf;
use rusty_core_pcf as pcf;
use rusty_core_scenario::NamedStep;
use rusty_core_setup::{
    Change, Event, Limit, LimitEvent, Message, StepEvent, StepName, Timer, cut_short,
};
use rusty_core_smf::{self as smf, ChangeFailure};
use rusty_core_types::{
    Dnn, PduSessionId, Snssai, Tac, Teid,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_udm as udm;
use rusty_core_ue as ue;
use rusty_core_upf as upf;

use crate::sim::name;

/// One line, or `None` if the event says nothing that another one does not. [`is_described`] has to
/// know which these are.
pub(crate) fn describe(
    kind: &EventKind<'_, Message, Timer, Event>,
    names: &BTreeMap<NodeId, String>,
    steps: &[NamedStep],
) -> Option<String> {
    Some(match kind {
        EventKind::Sent { to, message } => {
            format!(
                "sends {} to {}",
                message_name(&message.without_keys()),
                name(names, *to)
            )
        }
        EventKind::Lost(_) => "does not exist, so a message for it was lost".to_owned(),
        EventKind::Reported(Event::Amf(event)) => amf_event(event, names),
        EventKind::Reported(Event::Ausf(event)) => ausf_event(event),
        EventKind::Reported(Event::Udm(event)) => udm_event(event, names),
        EventKind::Reported(Event::Nssf(event)) => nssf_event(event),
        EventKind::Reported(Event::Pcf(event)) => pcf_event(event, names),
        EventKind::Reported(Event::Eir(event)) => eir_event(event),
        EventKind::Reported(Event::Nsacf(event)) => nsacf_event(event, names),
        EventKind::Reported(Event::Smf(event)) => smf_event(event, names),
        EventKind::Reported(Event::Upf(event)) => upf_event(event, names),
        EventKind::Reported(Event::DataNetwork(event)) => data_network_event(event, names),
        EventKind::Reported(Event::Gnb(event)) => gnb_event(event, names),
        EventKind::Reported(Event::Phone(event)) => phone_event(event, names)?,
        // There are many, and nobody wants to read them one by one.
        EventKind::Reported(Event::Measured(_)) => return None,
        EventKind::Reported(Event::Limit(event)) => limit_event(event, names)?,
        EventKind::Reported(Event::Step(event)) => step_event(event),
        EventKind::Reported(Event::Changed(change)) => change_name(change),
        EventKind::Reported(Event::Misdirected { from }) => {
            format!("cannot handle a message from {}", name(names, *from))
        }
        EventKind::Fault { fault, effect } => {
            let number = usize::try_from(*fault).ok();
            let step = number.and_then(|number| steps.get(number));
            let kind = if step.is_none_or(|step| step.fault) {
                "fault"
            } else {
                "step"
            };
            let name = step.map_or("without a name", |step| &step.name);
            format!("{kind} {name}: {}", fault_effect(effect, names))
        }
        // The sender has already been shown sending it.
        EventKind::Input(_) | EventKind::TimerSet { .. } | EventKind::TimerCancelled { .. } => {
            return None;
        }
    })
}

fn limit_event(event: &LimitEvent, names: &BTreeMap<NodeId, String>) -> Option<String> {
    let direction = |limit| match limit {
        Limit::Uplink | Limit::Function | Limit::UserPlane => "from",
        // A link has a limit of its own at the end of each sender.
        Limit::Downlink
        | Limit::N2
        | Limit::N3
        | Limit::N4
        | Limit::N6
        | Limit::N9
        | Limit::Xn
        | Limit::Sbi => "to",
    };
    // A cell has many phones at its other end.
    let whom = |peer: Option<NodeId>| peer.map_or("phones".to_owned(), |peer| name(names, peer));
    Some(match event {
        LimitEvent::Dropped {
            limit,
            peer,
            amount: Amount { packets, .. },
            before: _,
            rest: _,
        } => {
            let (direction, peer) = (direction(*limit), name(names, *peer));
            if *limit == Limit::Function {
                return Some(format!(
                    "has no room for a message from {peer}, which is lost"
                ));
            }
            let (plural, are) = if *packets == 1 {
                ("", "is")
            } else {
                ("s", "are")
            };
            format!("has no room for {packets} packet{plural} {direction} {peer}, which {are} lost")
        }
        LimitEvent::Returned { limit, peer, .. } => {
            let (direction, peer) = (direction(*limit), name(names, *peer));
            format!("had not sent something {direction} {peer}, which is gone")
        }
        LimitEvent::SentAgain { peer, at, .. } => {
            let peer = name(names, *peer);
            format!("has no room for a message to {peer} and sends it again at {at}")
        }
        LimitEvent::Full {
            limit: Limit::Function,
            ..
        } => "is full of messages".to_owned(),
        LimitEvent::Full {
            limit: Limit::UserPlane,
            ..
        } => "is full of user packets".to_owned(),
        LimitEvent::Free {
            limit: Limit::Function,
            ..
        } => "has room again for messages".to_owned(),
        LimitEvent::Free {
            limit: Limit::UserPlane,
            ..
        } => "has room again for user packets".to_owned(),
        LimitEvent::Full { limit, peer } => {
            format!("is full {} {}", direction(*limit), whom(*peer))
        }
        LimitEvent::Free { limit, peer } => {
            format!("has room again {} {}", direction(*limit), whom(*peer))
        }
        // As for measurements, there are many.
        LimitEvent::Waited { .. } => return None,
    })
}

/// Whether [`describe`] has something to say about an event. It is much faster, and has to name the
/// same events.
#[cfg(any(test, target_os = "linux"))]
pub(crate) fn is_described(kind: &EventKind<'_, Message, Timer, Event>) -> bool {
    !matches!(
        kind,
        EventKind::Input(_)
            | EventKind::TimerSet { .. }
            | EventKind::TimerCancelled { .. }
            | EventKind::Reported(
                Event::Measured(_)
                    | Event::Phone(ue::Event::Measured { .. })
                    | Event::Limit(LimitEvent::Waited { .. })
            )
    )
}

/// Right after the message that it is about has been shown.
fn fault_effect(effect: &FaultEffect<'_, Message>, names: &BTreeMap<NodeId, String>) -> String {
    match effect {
        FaultEffect::Dropped => "this message is lost".to_owned(),
        FaultEffect::Delayed { by } => format!("this message is {by:?} late"),
        FaultEffect::Changed(message) => {
            let name = message_name(&message.without_keys());
            format!("this message changes to {name}")
        }
        FaultEffect::Duplicated { after } => {
            format!("also sends a copy, {after:?} later, which later faults do not touch")
        }
        FaultEffect::Restarted => "loses its state and starts again".to_owned(),
        FaultEffect::Failed => "fails without a word".to_owned(),
        FaultEffect::Started => "starts again without its state".to_owned(),
        FaultEffect::Weakened { by, over } => {
            let level = match by {
                0 => "as strong as usual".to_owned(),
                _ => format!("{}.{:02} dB weaker than usual", by / 100, by % 100),
            };
            if over.is_zero() {
                format!("is {level} from now on")
            } else {
                format!("gets {level} within {over:?}")
            }
        }
        FaultEffect::Disconnected { from } => {
            format!("loses its association with {}", name(names, *from))
        }
        FaultEffect::LostUnderWay { to, message, .. } => {
            let message = message_name(&message.without_keys());
            format!("{message} to {} is lost on the way", name(names, *to))
        }
    }
}

fn message_name(message: &Message) -> String {
    match message {
        Message::N2(octets) => {
            let name = match ngap::Message::decode(octets) {
                Ok(received) => received.message.name(),
                Err(_) => "unreadable NGAP",
            };
            format!("{name} ({} octets)", octets.len())
        }
        Message::N2Lost => "loss of the N2 association".to_owned(),
        Message::Xn(octets) => {
            let name = match xnap::Message::decode(octets) {
                Ok(received) => received.message.name(),
                Err(_) => "unreadable XnAP",
            };
            format!("{name} ({} octets)", octets.len())
        }
        Message::Namf(message) => match &**message {
            namf::Message::N1N2MessageTransfer(_) => "message transfer request",
            namf::Message::N1N2MessageTransferResponse(Response { result: Ok(_), .. }) => {
                "message transfer response"
            }
            namf::Message::N1N2MessageTransferResponse(Response { result: Err(_), .. }) => {
                "message transfer error"
            }
            namf::Message::NotifyTransferFailure(_) => "notice that a phone was not reached",
            namf::Message::NotifyTransferFailureResponse(_) => {
                "answer to the notice that a phone was not reached"
            }
        }
        .to_owned(),
        Message::Nsmf(message) => nsmf_name(message).to_owned(),
        Message::Nausf(message) => nausf_name(message).to_owned(),
        Message::Neir(message) => neir_name(message).to_owned(),
        Message::Nnsacf(message) => nnsacf_name(message).to_owned(),
        Message::Nnssf(message) => nnssf_name(message).to_owned(),
        Message::Npcf(message) => npcf_name(message).to_owned(),
        Message::Nudm(message) => nudm_name(message).to_owned(),
        Message::N4(Datagram(octets)) => {
            let name = match pfcp::Message::decode(octets) {
                Ok(received) => received.message.body.name(),
                Err(_) => "unreadable PFCP",
            };
            format!("{name} ({} octets)", octets.len())
        }
        Message::N3(datagram) | Message::N9(datagram) | Message::XnU(datagram) => {
            tunnel_packet_name(&datagram.octets)
        }
        Message::N6(packet) => packet_name(packet),
        Message::Uplink(uplink) => uplink_name(uplink),
        Message::Downlink(downlink) => downlink_name(downlink),
        Message::UplinkNotSent(uplink) => format!("{}, not sent", uplink_name(uplink)),
        Message::DownlinkNotSent(downlink) => format!("{}, not sent", downlink_name(downlink)),
        Message::Command(command) => command_name(command),
        Message::Overloaded(true) => "word that it has too much to do".to_owned(),
        Message::Overloaded(false) => "word that it has time again".to_owned(),
        // Leaves out which phone it is.
        Message::AmfCommand(amf::Command::Deregister { cause, .. }) => {
            format!("command to remove a phone from the network ({cause:?})")
        }
        Message::SmfCommand(smf::Command::ReleaseSession { session, cause, .. }) => {
            format!("command to end session {session} of a phone ({cause:?})")
        }
        Message::PcfCommand(command) => pcf_command_name(command),
        Message::GnbCommand(command) => gnb_command_name(command),
        Message::NssfCommand(command) => nssf_command_name(command),
    }
}

fn pcf_command_name(command: &pcf::Command) -> String {
    match command {
        pcf::Command::Change { slice, change } => format!(
            "command to change the policy for slice {slice}: {}",
            policy(change)
        ),
        pcf::Command::Revert { slice } => format!("command to end the change for slice {slice}"),
        pcf::Command::LimitPhones(limit) => {
            format!("command to limit each phone: {}", limit_of_phones(limit))
        }
        pcf::Command::EndLimit => "command to end the limit for phones".to_owned(),
        pcf::Command::AddAllowance { allowance, .. } => format!(
            "command to count the data of a new phone, which includes {} octets",
            allowance.included
        ),
        pcf::Command::AddData { amount, .. } => {
            format!("command to add {amount} octets of data to a phone")
        }
        pcf::Command::UseUpData { amount: None, .. } => {
            "command to take the data that is left from a phone".to_owned()
        }
        pcf::Command::UseUpData {
            amount: Some(amount),
            ..
        } => format!("command to take {amount} octets of data from a phone"),
        pcf::Command::RenewData { .. } => {
            "command to begin a new period of data for a phone".to_owned()
        }
        pcf::Command::SetFlows(_) => {
            "command to change which streams have flows of their own".to_owned()
        }
    }
}

fn nssf_command_name(command: &nssf::Command) -> String {
    match command {
        nssf::Command::Withdraw { slice, areas } => {
            format!(
                "command to take slice {slice} away {}",
                places(areas.as_ref())
            )
        }
        nssf::Command::Restore {
            slice,
            areas,
            except,
        } => {
            format!(
                "command to bring slice {slice} back {}",
                places_except(areas.as_ref(), except)
            )
        }
    }
}

const fn nausf_name(message: &nausf::Message) -> &'static str {
    match message {
        nausf::Message::Authenticate(_) => "authentication request",
        nausf::Message::AuthenticateResponse(Response { result: Ok(_), .. }) => {
            "authentication challenge"
        }
        nausf::Message::AuthenticateResponse(Response { result: Err(_), .. }) => {
            "authentication error"
        }
        nausf::Message::Confirm(_) => "authentication confirmation request",
        nausf::Message::ConfirmResponse(Response { result: Ok(_), .. }) => "authentication result",
        nausf::Message::ConfirmResponse(Response { result: Err(_), .. }) => {
            "authentication confirmation error"
        }
        nausf::Message::ContinueEap(_) => "EAP response",
        nausf::Message::ContinueEapResponse(Response { result, .. }) => match result {
            Ok(nausf::EapStep::Request(_)) => "EAP request",
            Ok(nausf::EapStep::Success { .. } | nausf::EapStep::Failure(_)) => {
                "authentication result"
            }
            Err(_) => "authentication error",
        },
    }
}

fn gnb_command_name(command: &gnb::Command) -> String {
    let name = match command {
        gnb::Command::AddNeighbor { neighbor, .. } => {
            return format!("command to let phones go to gNB {} too", neighbor.id);
        }
        gnb::Command::TakePhones(Some(most)) => {
            let plural = if *most == 1 { "" } else { "s" };
            return format!("command to take at most {most} phone{plural}");
        }
        gnb::Command::TakePhones(None) => "command to take any number of phones",
        gnb::Command::HandOver { .. } => "command to hand over a phone",
        gnb::Command::Carry(capacity) => {
            let most = |bits: Option<NonZeroU64>| {
                let bits = bits.and_then(|bits| BitRate::new(bits.get()));
                bits.map_or_else(|| "anything".to_owned(), rate)
            };
            let (up, down) = (most(capacity.uplink), most(capacity.downlink));
            return format!("command to guarantee at most {up} up, {down} down");
        }
        gnb::Command::AddSecond { .. } => "command to use a second gNB",
        gnb::Command::MoveSessions { .. } => "command to move sessions between two gNBs",
        gnb::Command::ReleaseSecond { .. } => "command to stop using a second gNB",
        gnb::Command::ReplaceSecond { .. } => "command to use another second gNB",
    };
    name.to_owned()
}

const fn nsmf_name(message: &nsmf::Message) -> &'static str {
    match message {
        nsmf::Message::CreateSmContext(_) => "session request",
        nsmf::Message::CreateSmContextResponse(Response { result: Ok(_), .. }) => {
            "session response"
        }
        nsmf::Message::CreateSmContextResponse(Response { result: Err(_), .. }) => "session error",
        nsmf::Message::UpdateSmContext(_) => "session update request",
        nsmf::Message::UpdateSmContextResponse(Response { result: Ok(_), .. }) => {
            "session update response"
        }
        nsmf::Message::UpdateSmContextResponse(Response { result: Err(_), .. }) => {
            "session update error"
        }
        nsmf::Message::ReleaseSmContext(_) => "session release request",
        nsmf::Message::ReleaseSmContextResponse(_) => "session release response",
        nsmf::Message::NotifySmContextStatus(_) => "notice that a session is gone",
        nsmf::Message::NotifySmContextStatusResponse(_) => {
            "answer to the notice that a session is gone"
        }
    }
}

const fn neir_name(message: &neir::Message) -> &'static str {
    match message {
        neir::Message::CheckEquipmentIdentity(_) => "equipment check request",
        neir::Message::CheckEquipmentIdentityResponse(_) => "equipment check response",
    }
}

const fn nnsacf_name(message: &nnsacf::Message) -> &'static str {
    match message {
        nnsacf::Message::UpdatePhones(_) => "update of the phones in slices",
        nnsacf::Message::UpdatePhonesResponse(_) => "answer to the update of the phones in slices",
        nnsacf::Message::UpdateSessions(_) => "update of the data sessions in a slice",
        nnsacf::Message::UpdateSessionsResponse(_) => {
            "answer to the update of the data sessions in a slice"
        }
    }
}

const fn nnssf_name(message: &nnssf::Message) -> &'static str {
    match message {
        nnssf::Message::SelectSlices(_) => "slice selection request",
        nnssf::Message::SelectSlicesResponse(Response { result: Ok(_), .. }) => {
            "slice selection response"
        }
        nnssf::Message::SelectSlicesResponse(Response { result: Err(_), .. }) => {
            "slice selection error"
        }
        nnssf::Message::UpdateAvailability(_) => "report of supported slices",
        nnssf::Message::UpdateAvailabilityResponse(_) => "answer to the supported slices",
        nnssf::Message::DeleteAvailability(_) => "withdrawal of the supported slices",
        nnssf::Message::DeleteAvailabilityResponse(_) => "answer to the withdrawal",
        nnssf::Message::Subscribe(_) => "subscription to changes of slices",
        nnssf::Message::SubscribeResponse(_) => "answer to the subscription",
        nnssf::Message::Notify(_) => "notice that slices changed",
        nnssf::Message::NotifyResponse(_) => "answer to the notice that slices changed",
    }
}

const fn npcf_name(message: &npcf::Message) -> &'static str {
    match message {
        npcf::Message::CreateSmPolicy(_) => "session policy request",
        npcf::Message::CreateSmPolicyResponse(Response { result: Ok(_), .. }) => {
            "session policy response"
        }
        npcf::Message::CreateSmPolicyResponse(Response { result: Err(_), .. }) => {
            "session policy error"
        }
        npcf::Message::UpdateNotify(_) => "notice that a session policy changed",
        npcf::Message::UpdateNotifyResponse(_) => "answer to the notice about a session policy",
        npcf::Message::UpdateSmPolicy(_) => "report of the data that a session used",
        npcf::Message::UpdateSmPolicyResponse(_) => "answer to the report of used data",
        npcf::Message::DeleteSmPolicy(_) => "session policy deletion request",
        npcf::Message::DeleteSmPolicyResponse(_) => "session policy deletion response",
        npcf::Message::CreateAmPolicy(_) => "phone policy request",
        npcf::Message::CreateAmPolicyResponse(Response { result: Ok(_), .. }) => {
            "phone policy response"
        }
        npcf::Message::CreateAmPolicyResponse(Response { result: Err(_), .. }) => {
            "phone policy error"
        }
        npcf::Message::UpdateAmPolicy(_) => "notice that a phone policy changed",
        npcf::Message::UpdateAmPolicyResponse(_) => "answer to the notice about a phone policy",
        npcf::Message::DeleteAmPolicy(_) => "phone policy deletion request",
        npcf::Message::DeleteAmPolicyResponse(_) => "phone policy deletion response",
    }
}

/// How much all data sessions of a phone may use together.
fn limit_of_phones(limit: &pcf::Limit) -> String {
    policy(&pcf::Change {
        priority: None,
        uplink: limit.uplink,
        downlink: limit.downlink,
        five_qi: None,
    })
}

/// What a policy changes.
fn policy(change: &pcf::Change) -> String {
    let pcf::Change {
        uplink,
        downlink,
        five_qi,
        priority,
    } = change;
    let uplink = uplink.map(|it| format!("{} up", rate(it)));
    let downlink = downlink.map(|it| format!("{} down", rate(it)));
    let five_qi = five_qi.map(|number| format!("5QI {}", number.get()));
    let priority = priority.map(|level| format!("priority {}", level.get()));
    let what = uplink.into_iter().chain(downlink);
    list(what.chain(five_qi).chain(priority))
}

/// Where a slice goes away or comes back.
fn places(areas: Option<&BTreeSet<Tac>>) -> String {
    match areas {
        Some(areas) => format!("in area {}", list(areas)),
        None => "everywhere".to_owned(),
    }
}

fn places_except(areas: Option<&BTreeSet<Tac>>, except: &BTreeSet<Tac>) -> String {
    let places = places(areas);
    if except.is_empty() {
        places
    } else {
        format!("{places} except in area {}", list(except))
    }
}

/// Things with commas in between.
fn list(things: impl IntoIterator<Item = impl fmt::Display>) -> String {
    let things: Vec<_> = things.into_iter().map(|it| it.to_string()).collect();
    things.join(", ")
}

fn change_name(change: &Change) -> String {
    let named = |what: &str, names: &[String]| {
        (!names.is_empty()).then(|| format!("{what} {}", list(names)))
    };
    let parts = [
        named("phones", &change.phones),
        named("groups", &change.groups),
        named("steps", &change.steps),
    ];
    let parts: Vec<_> = parts.into_iter().flatten().collect();
    format!("somebody adds {}", parts.join("; "))
}

fn uplink_name(uplink: &gnb::Uplink) -> String {
    match uplink {
        gnb::Uplink::Connect { .. } => "radio connection request",
        gnb::Uplink::Nas(_) => "NAS message",
        gnb::Uplink::Data { packet, .. } => return packet_name(packet),
        gnb::Uplink::HearsBetter(_) => "report of a better gNB",
        gnb::Uplink::HearsSecond { .. } => "report about a second gNB",
        gnb::Uplink::Arrive { .. } => "arrival from another gNB",
        gnb::Uplink::LostSecond { .. } => "loss of the second gNB",
        gnb::Uplink::UsesSecond { .. } => "answer that it uses a second gNB",
        gnb::Uplink::Listen(_) => "phone listens for pages",
        gnb::Uplink::Resume { cause, .. } => match cause {
            gnb::ResumeCause::Called => "answer to a call while it rests",
            gnb::ResumeCause::Signaling => "request to stop resting, to say something",
            gnb::ResumeCause::Data => "request to stop resting, to send a packet",
            gnb::ResumeCause::Update => "news that it rests here",
        },
        gnb::Uplink::StopListening(_) => "phone ignores pages",
        gnb::Uplink::ListenForCall(_) => "phone listens for calls while it rests",
        gnb::Uplink::StopListeningForCall(_) => "phone ignores calls",
        gnb::Uplink::Silence => "the end of its signal",
        gnb::Uplink::Release => "loss of the radio connection",
    }
    .to_owned()
}

fn downlink_name(downlink: &gnb::Downlink) -> String {
    match downlink {
        gnb::Downlink::Heard(_) => "answer to the radio connection request",
        gnb::Downlink::Reject { .. } => "radio connection reject",
        gnb::Downlink::Nas(_) => "NAS message",
        gnb::Downlink::Data { packet, .. } => return packet_name(packet),
        gnb::Downlink::SessionReady { .. } => "radio setup of a session",
        gnb::Downlink::SessionReleased { .. } => "radio release of a session",
        gnb::Downlink::HandOver { .. } => "command to go to another gNB",
        gnb::Downlink::NewKey(_) => "command to use its new keys",
        gnb::Downlink::Arrived => "welcome from the new gNB",
        gnb::Downlink::Silence => "the end of its signal",
        gnb::Downlink::Signal => "its signal again",
        gnb::Downlink::LeaveSecond => "command to leave the second gNB",
        gnb::Downlink::SecondServes(_) => "sessions of the second gNB",
        gnb::Downlink::UseSecond { .. } => "command to use a second gNB",
        gnb::Downlink::Page(_) => "page",
        gnb::Downlink::Rest { .. } => "command to rest",
        gnb::Downlink::CallResting(_) => "call while it rests",
        gnb::Downlink::Resumed => "permission to stop resting",
        gnb::Downlink::CannotResume => "answer that the gNB does not know it",
        gnb::Downlink::Release => "radio connection release",
        gnb::Downlink::NoConnection => "missing connection",
    }
    .to_owned()
}

fn peer_restarted(names: &BTreeMap<NodeId, String>, peer: NodeId) -> String {
    let peer = name(names, peer);
    format!("noticed that {peer} restarted, and dropped what it had before")
}

fn packet_name(packet: &IpPacket) -> String {
    format!("IP packet ({} octets)", packet.octets.len())
}

fn tunnel_packet_name(octets: &[u8]) -> String {
    let name = match gtpu::Packet::decode(octets).map(|packet| packet.message) {
        Ok(gtpu::Message::Data(_)) => "tunnel packet",
        Ok(gtpu::Message::EchoRequest) => "tunnel echo request",
        Ok(gtpu::Message::EchoResponse) => "tunnel echo response",
        Ok(gtpu::Message::ErrorIndication { .. }) => "tunnel error",
        Ok(gtpu::Message::SupportedExtensionHeaders(_)) => "list of tunnel extensions",
        Ok(gtpu::Message::EndMarker) => "end of a tunnel",
        Err(_) => "unreadable tunnel packet",
    };
    format!("{name} ({} octets)", octets.len())
}

const fn nudm_name(message: &nudm::Message) -> &'static str {
    match message {
        nudm::Message::GenerateAuthData(_) => "authentication data request",
        nudm::Message::GenerateAuthDataResponse(Response { result: Ok(_), .. }) => {
            "authentication data"
        }
        nudm::Message::GenerateAuthDataResponse(Response { result: Err(_), .. }) => {
            "authentication data error"
        }
        nudm::Message::ConfirmAuth(_) => "authentication report",
        nudm::Message::ConfirmAuthResponse(_) => "authentication report response",
        nudm::Message::RegisterAmf(_) => "AMF registration request",
        nudm::Message::RegisterAmfResponse(_) => "AMF registration response",
        nudm::Message::DeregisterAmf(_) => "AMF deregistration request",
        nudm::Message::DeregisterAmfResponse(_) => "AMF deregistration response",
        nudm::Message::RegisterSmf(_) => "SMF registration request",
        nudm::Message::RegisterSmfResponse(_) => "SMF registration response",
        nudm::Message::DeregisterSmf(_) => "SMF deregistration request",
        nudm::Message::DeregisterSmfResponse(_) => "SMF deregistration response",
        nudm::Message::GetAccessData(_) => "access data request",
        nudm::Message::GetAccessDataResponse(Response { result: Ok(_), .. }) => "access data",
        nudm::Message::GetAccessDataResponse(Response { result: Err(_), .. }) => {
            "access data error"
        }
        nudm::Message::GetSessionData(_) => "session data request",
        nudm::Message::GetSessionDataResponse(Response { result: Ok(_), .. }) => "session data",
        nudm::Message::GetSessionDataResponse(Response { result: Err(_), .. }) => {
            "session data error"
        }
    }
}

fn command_name(command: &ue::Command) -> String {
    match command {
        ue::Command::Register => "command to register".to_owned(),
        ue::Command::Deregister => "command to leave the network".to_owned(),
        ue::Command::SwitchOff => "command to switch off".to_owned(),
        ue::Command::Vanish { .. } => "command to vanish".to_owned(),
        ue::Command::OpenSession { session, .. } => {
            format!("command to open data session {session}")
        }
        ue::Command::CloseSession(session) => format!("command to close data session {session}"),
        ue::Command::StopWanting(Some(session)) => {
            format!("command not to ask for data session {session} again")
        }
        ue::Command::StopWanting(None) => {
            "command not to ask for its data sessions again".to_owned()
        }
        ue::Command::Ping { session, to } => {
            format!("command to ping {to} in data session {session}")
        }
        ue::Command::ChangeTraffic { to, .. } => match to {
            ue::NewTraffic::Streams(traffic) if traffic.apps.is_empty() => {
                "command to stop its traffic".to_owned()
            }
            ue::NewTraffic::Streams(_) => "command to change its traffic".to_owned(),
            ue::NewTraffic::Behavior { name, .. } => format!("command to {name}"),
        },
        ue::Command::EndTraffic { change: Some(_) } => {
            "command to go on with the traffic of before".to_owned()
        }
        ue::Command::EndTraffic { change: None } => {
            "command to go on with its own traffic".to_owned()
        }
        ue::Command::Move { .. } => "command to move".to_owned(),
        ue::Command::Misbehave { how, .. } => format!("command to {}", misbehavior(*how)),
    }
}

const fn no_handover(why: gnb::WhyNoHandover) -> &'static str {
    use gnb::WhyNoHandover;
    match why {
        WhyNoHandover::AlreadyThere => "the phone is there already",
        WhyNoHandover::NoConnection => "the phone has no connection",
        WhyNoHandover::NoSession => "the phone has no data session",
        WhyNoHandover::NotHeard => "the phone does not hear that gNB",
        WhyNoHandover::NotNeighbor => "phones cannot go there from here",
        WhyNoHandover::Busy => "its last handover is not finished",
        WhyNoHandover::NotSent => "the AMF cannot be asked",
    }
}

const fn misbehavior(how: ue::Misbehavior) -> &'static str {
    match how {
        ue::Misbehavior::Replay => "replay messages",
        ue::Misbehavior::Flood => "flood the core with registrations",
        ue::Misbehavior::Malformed => "send malformed messages",
        ue::Misbehavior::WrongKeys => "use wrong keys",
        ue::Misbehavior::TakeOver => "take over connections of others",
    }
}

fn step_event(event: &StepEvent) -> String {
    let members = |members: Option<usize>| match members {
        None => String::new(),
        Some(members) => format!(" for {members}"),
    };
    let StepName { step, .. } = event.step();
    match event {
        StepEvent::Began { members: count, .. } => {
            format!("step {step} begins{}", members(*count))
        }
        StepEvent::NextRound {
            round,
            members: count,
            ..
        } => format!("round {round} of step {step} begins{}", members(*count)),
        StepEvent::NextStage {
            stage,
            members: count,
            ..
        } => format!(
            "stage {stage} of step {step} begins{}",
            members(Some(*count))
        ),
        StepEvent::Undone(_) => format!("step {step} is undone"),
        StepEvent::NeverBegan { missing: why, .. } => {
            format!("step {step} never begins, {why}")
        }
        StepEvent::CutShort { left, .. } => format!("step {step} is {}", cut_short(*left)),
    }
}

#[expect(clippy::too_many_lines, reason = "a table with one entry per event")]
fn amf_event(event: &amf::Event, names: &BTreeMap<NodeId, String>) -> String {
    match event {
        amf::Event::PeerRestarted(peer) => peer_restarted(names, *peer),
        amf::Event::SlicesChanged { phone, allowed } if allowed.is_empty() => {
            format!(
                "took all slices from phone {}, which registers again",
                phone.get()
            )
        }
        amf::Event::SlicesChanged { phone, allowed } => {
            format!(
                "lets phone {} use {} from now on",
                phone.get(),
                all_slices(allowed)
            )
        }
        amf::Event::LimitChanged(phone) => format!("changed the limit of phone {}", phone.get()),
        amf::Event::LimitNotChanged { phone, cause } => {
            format!(
                "could not change the limit of phone {}: {}",
                phone.get(),
                reason(*cause)
            )
        }
        amf::Event::NoPolicy { error, .. } => {
            format!("got no policy for a phone: {error:?}")
        }
        amf::Event::SlicesFull { phone, slices } => {
            let slices = all_slices(slices);
            format!("found no room for phone {} in {slices}", phone.get())
        }
        amf::Event::SlicesNotCounted(phone) => format!(
            "lets phone {} in without knowing whether its slices have room, because nobody answers",
            phone.get()
        ),
        amf::Event::SlicesNotConfirmed(phone) => {
            format!(
                "got no answer from phone {} about its new slices",
                phone.get()
            )
        }
        amf::Event::PhoneConnected { phone, gnb } => {
            format!(
                "gave a phone at {} the number {}",
                name(names, *gnb),
                phone.get()
            )
        }
        amf::Event::Authenticated(phone) => format!("authenticated phone {}", phone.get()),
        amf::Event::DeviceChecked {
            phone,
            pei: _,
            status,
        } => format!(
            "learned that the device of phone {} is {}",
            phone.get(),
            word(*status)
        ),
        amf::Event::DeviceNotChecked { phone, pei: _ } => format!(
            "goes on with phone {} without a check of its device, which was not answered",
            phone.get()
        ),
        amf::Event::Recognized(phone) => {
            format!("recognized phone {} by its keys", phone.get())
        }
        amf::Event::StillRegistered(phone) => format!(
            "still had a registration of phone {}, which starts anew",
            phone.get()
        ),
        amf::Event::RegistrationRequested {
            phone,
            kind,
            is_repeated,
        } => {
            let again = if *is_repeated { " again" } else { "" };
            format!(
                "is asked{again} by phone {} for {kind:?} registration",
                phone.get()
            )
        }
        amf::Event::SlicesAvailable(areas) if areas.is_empty() => {
            "learns that no slice is there any more".to_owned()
        }
        amf::Event::SlicesAvailable(areas) => {
            let areas = areas.iter().map(|area| {
                let slices = list(&area.slices);
                format!("{slices} in area {}", area.area.tac)
            });
            let areas: Vec<_> = areas.collect();
            format!("learns which slices there are: {}", areas.join("; "))
        }
        amf::Event::NssfSilent => {
            "got no answer from the NSSF about the slices in its areas, and tries again later"
                .to_owned()
        }
        amf::Event::BetterServedBy { phone, set } => format!(
            "cannot pass phone {} on to AMF set {set}, which has more of its slices",
            phone.get()
        ),
        amf::Event::RegistrationAccepted(phone) => format!("accepted phone {}", phone.get()),
        amf::Event::ServiceRequested { phone, kind } => {
            format!("got a service request of phone {}: {kind:?}", phone.get())
        }
        amf::Event::ServiceAccepted(phone) => format!("serves phone {} again", phone.get()),
        amf::Event::ServiceRefused { phone, cause } => {
            format!("does not serve phone {}: {cause:?}", phone.get())
        }
        amf::Event::ServiceFailed { phone, cause } => {
            format!("lost phone {} at its gNB: {}", phone.get(), reason(*cause))
        }
        amf::Event::RegisteredPhones(number) => format!("has {number} registered phones"),
        amf::Event::Registered { phone, guti } => {
            format!("registered phone {} as {guti}", phone.get())
        }
        amf::Event::NotRegistered { phone, reason } => {
            format!(
                "did not register phone {}: {}",
                phone.get(),
                not_registered(*reason)
            )
        }
        amf::Event::Rests(phone) => format!("knows that phone {} rests", phone.get()),
        amf::Event::RestsNoMore(phone) => {
            format!("knows that phone {} does not rest any more", phone.get())
        }
        amf::Event::PhoneSilent(phone) => {
            format!("got no answer from phone {} and gives up", phone.get())
        }
        amf::Event::HandoverUnderWay(phone) => {
            let phone = phone.get();
            format!("is asked again to hand phone {phone} over, which it is doing already")
        }
        amf::Event::HandoverStarted { phone, gnb } => format!(
            "is asked to have phone {} handed over to {}",
            phone.get(),
            name(names, *gnb)
        ),
        amf::Event::HandedOver {
            phone,
            new_number,
            gnb,
        } => format!(
            "handed phone {} over to {}, where it has the number {}",
            phone.get(),
            name(names, *gnb),
            new_number.get()
        ),
        amf::Event::NotRepeated(phone) => {
            format!(
                "does not send again what did not reach phone {}",
                phone.get()
            )
        }
        amf::Event::HandoverFailed { phone, cause } => {
            format!("gave up the handover of phone {}: {cause}", phone.get())
        }
        amf::Event::PathSwitched { phone, gnb } => format!(
            "sends the packets for phone {} to {}, where it is now",
            phone.get(),
            name(names, *gnb)
        ),
        amf::Event::PathNotSwitched { phone, gnb } => format!(
            "does not serve phone {} at {}",
            phone.get(),
            name(names, *gnb)
        ),
        amf::Event::WrongCapabilities(phone) => format!(
            "is told other security capabilities of phone {} than the phone said",
            phone.get()
        ),
        amf::Event::PhoneTurnedAway(gnb) => format!(
            "turned away a phone at {}: its message is too long, or too many did not prove who they are",
            name(names, *gnb)
        ),
        amf::Event::PhoneReleased(phone) => format!("released phone {}", phone.get()),
        amf::Event::UnreadableNas { phone, error } => {
            format!(
                "got a message of phone {} it cannot read: {error}",
                phone.get()
            )
        }
        amf::Event::UnexpectedNas(phone) => {
            format!("dropped an unexpected message of phone {}", phone.get())
        }
        amf::Event::NasNotSent { phone, error } => {
            format!("could not send a message to phone {}: {error}", phone.get())
        }
        amf::Event::WrongPhone(cause) => {
            format!("got a message for a phone it does not know: {cause}")
        }
        amf::Event::GnbAccepted(gnb) => {
            format!("accepted gNB {} of network {}", gnb.gnb, gnb.plmn)
        }
        amf::Event::GnbRefused { gnb, cause } => {
            format!("refused gNB {} of network {}: {cause}", gnb.gnb, gnb.plmn)
        }
        amf::Event::GnbLost(gnb) => format!("lost {}", name(names, *gnb)),
        amf::Event::GnbReset { gnb, cause } => {
            format!("was reset by {}: {}", name(names, *gnb), reason(*cause))
        }
        amf::Event::ReportedByGnb { gnb, cause } => {
            format!(
                "got an error from {}: {}",
                name(names, *gnb),
                reason(*cause)
            )
        }
        amf::Event::TransferRefused(error) => {
            format!("could not pass on a message of an SMF: {error:?}")
        }
        amf::Event::NotForwarded { phone, session } => format!(
            "returned a message about session {session} to phone {}, because no SMF has it",
            phone.get()
        ),
        // These leave out which subscriber they are about.
        amf::Event::Deregistered { departure, .. } => match departure {
            amf::Departure::Wanted => "let a phone leave".to_owned(),
            amf::Departure::SwitchedOff => "learned that a phone is switched off".to_owned(),
            amf::Departure::Silent => "gave up a phone that was silent for too long".to_owned(),
            amf::Departure::Removed(cause) => {
                format!("removed a phone from the network: {cause:?}")
            }
        },
        amf::Event::NothingToDeregister(_) => {
            "could not remove a phone, because it is not registered".to_owned()
        }
        amf::Event::SessionGivenUp { session, .. } => {
            format!("ended session {session} of a phone")
        }
        amf::Event::SmfSilent { session, .. } => {
            format!("gave up session {session} of a phone, because the SMF does not answer")
        }
        amf::Event::SessionReleased { session, .. } => {
            format!("learned that session {session} of a phone is gone")
        }
        amf::Event::Unreadable(error) => format!("got a message it cannot read: {error}"),
        amf::Event::Ignored => "ignored a message that it does not expect".to_owned(),
        amf::Event::NotSent(error) => format!("could not send a message: {error}"),
        amf::Event::Paged { attempt: 1, .. } => "calls a phone that is not connected".to_owned(),
        amf::Event::Paged { attempt, .. } => {
            format!("calls a phone that is not connected (attempt {attempt})")
        }
        amf::Event::NotReached(_) => "called a phone in vain, and gives up".to_owned(),
    }
}

/// Why the AMF did not register a phone.
fn not_registered(failure: amf::Failure) -> String {
    match failure {
        amf::Failure::Authentication => "it did not prove who it is".to_owned(),
        amf::Failure::Rejected(cause) => format!("the network rejected it ({cause:?})"),
        amf::Failure::SecurityModeRefused(cause) => {
            format!("it refused to protect its messages ({cause:?})")
        }
        amf::Failure::ContextNotSetUp(cause) => {
            format!("its gNB could not serve it ({})", reason(cause))
        }
        amf::Failure::Left => "it wanted to leave".to_owned(),
        amf::Failure::NoAnswer => "it did not answer".to_owned(),
        amf::Failure::ConnectionLost(cause) => format!("its gNB lost it ({})", reason(cause)),
    }
}

fn eir_event(event: &eir::Event) -> String {
    match event {
        eir::Event::Checked { supi: _, status } => {
            format!("says that a device is {}", word(*status))
        }
        eir::Event::Ignored => "ignored a message that it does not expect".to_owned(),
    }
}

fn nsacf_event(event: &nsacf::Event, names: &BTreeMap<NodeId, String>) -> String {
    let who = |member: &nsacf::Member| match member.session {
        Some(session) => format!("session {session} of a phone"),
        None => "a phone".to_owned(),
    };
    let count = |member: &nsacf::Member, count: usize| {
        let kind = match (member.session, count) {
            (Some(_), 1) => "session",
            (Some(_), _) => "sessions",
            (None, 1) => "phone",
            (None, _) => "phones",
        };
        format!("{count} {kind}")
    };
    match event {
        nsacf::Event::Admitted {
            slice,
            member,
            count: now,
        } => format!(
            "let {} into slice {slice}, which has {} now",
            who(member),
            count(member, *now)
        ),
        nsacf::Event::Full {
            slice,
            member,
            count: now,
        } => format!(
            "has no room for {} in slice {slice}, which has {}",
            who(member),
            count(member, *now)
        ),
        nsacf::Event::Left {
            slice,
            member,
            count: now,
        } => format!(
            "knows that {} left slice {slice}, which has {} now",
            who(member),
            count(member, *now)
        ),
        nsacf::Event::PeerRestarted(peer) => format!(
            "noticed that {} restarted, and counts nothing of before",
            name(names, *peer)
        ),
        nsacf::Event::Ignored => "ignored a message that it does not expect".to_owned(),
    }
}

/// What the register says about a device.
const fn word(status: EquipmentStatus) -> &'static str {
    match status {
        EquipmentStatus::Permitted => "permitted",
        EquipmentStatus::Prohibited => "prohibited",
    }
}

fn nssf_event(event: &nssf::Event) -> String {
    match event {
        nssf::Event::AvailabilityUpdated(set) => format!("knows what AMF set {set} supports"),
        nssf::Event::AvailabilityDeleted(set) => {
            format!("forgot what AMF set {set} supports")
        }
        nssf::Event::SliceWithdrawn { slice, areas } => {
            format!("took slice {slice} away {}", places(areas.as_ref()))
        }
        nssf::Event::SliceRestored {
            slice,
            areas,
            except,
        } => {
            format!(
                "brought slice {slice} back {}",
                places_except(areas.as_ref(), except)
            )
        }
        nssf::Event::Refused(error) => format!("refused a request: {error:?}"),
        nssf::Event::Ignored => "ignored a message that it does not expect".to_owned(),
    }
}

fn pcf_event(event: &pcf::Event, names: &BTreeMap<NodeId, String>) -> String {
    match event {
        pcf::Event::PeerRestarted(peer) => peer_restarted(names, *peer),
        pcf::Event::PolicyChanged {
            slice,
            change,
            sessions,
        } => format!(
            "changed the policy for slice {slice} to {}, which concerns {}",
            policy(change),
            open_sessions(*sessions)
        ),
        pcf::Event::PolicyReverted { slice, sessions } => format!(
            "ended the change for slice {slice}, which concerns {}",
            open_sessions(*sessions)
        ),
        pcf::Event::ChangeRefused { session, error, .. } => {
            format!("could not change the policy of session {session} of a phone: {error:?}")
        }
        pcf::Event::PhonesLimited { limit, phones } => format!(
            "limited each phone to {}, which changes it for {phones} registered phones",
            limit_of_phones(limit)
        ),
        pcf::Event::FlowsChanged { sessions } => format!(
            "gave some phones other flows of their own, which concerns {}",
            open_sessions(*sessions)
        ),
        pcf::Event::LimitEnded { phones } => {
            format!("ended the limit for phones, which changes it for {phones} registered phones")
        }
        pcf::Event::LimitRefused { error, .. } => {
            format!("could not change the limit of a phone: {error:?}")
        }
        pcf::Event::ChangeUnanswered { session, .. } => format!(
            "got no answer about session {session} of a phone, which may still go by what counted before"
        ),
        pcf::Event::LimitUnanswered { .. } => {
            "got no answer about the limit of a phone, which may still have the one before"
                .to_owned()
        }
        pcf::Event::DataUsedUp { .. } => "noticed that a phone has used up its data".to_owned(),
        pcf::Event::DataAdded { amount, left, .. } => {
            format!("added {amount} octets of data to a phone, which now has {left}")
        }
        pcf::Event::DataTaken { amount, left, .. } => {
            format!("took {amount} octets of data from a phone, which now has {left}")
        }
        pcf::Event::PeriodBegan { included, .. } => {
            format!("began a new period for a phone, which now has {included} octets of data")
        }
        pcf::Event::AmfRefused(error) => format!("refused a request: {error:?}"),
        pcf::Event::Refused(error) => format!("refused a request: {error:?}"),
        pcf::Event::Ignored => "ignored a message that it does not expect".to_owned(),
    }
}

fn open_sessions(count: u32) -> String {
    match count {
        1 => "1 open session".to_owned(),
        _ => format!("{count} open sessions"),
    }
}

fn ausf_event(event: &ausf::Event) -> String {
    match event {
        ausf::Event::ChallengeSent(id) => format!("started authentication {}", id.0),
        ausf::Event::Authenticated(id) => format!("confirmed authentication {}", id.0),
        ausf::Event::NotAuthenticated(id) => format!("denied authentication {}", id.0),
        ausf::Event::Abandoned(id) => format!("gave up on authentication {}", id.0),
        ausf::Event::Refused(error) => format!("refused a request: {error:?}"),
        ausf::Event::NotRecorded(error) => format!("could not report a result: {error:?}"),
        ausf::Event::Ignored => "ignored a message that it does not expect".to_owned(),
    }
}

/// Leaves out which subscriber it is about.
fn udm_event(event: &udm::Event, names: &BTreeMap<NodeId, String>) -> String {
    match event {
        udm::Event::PeerRestarted(peer) => peer_restarted(names, *peer),
        udm::Event::ChallengeMade(_) => "made a challenge".to_owned(),
        udm::Event::Resynchronized(_) => "goes on with the sequence number of the phone".to_owned(),
        udm::Event::ResultRecorded(result) if result.success => {
            "recorded a successful authentication".to_owned()
        }
        udm::Event::ResultRecorded(_) => "recorded a failed authentication".to_owned(),
        udm::Event::AmfRegistered { guami, .. } => {
            format!("recorded that AMF {guami} serves a phone")
        }
        udm::Event::AmfDeregistered(_) => "recorded that no AMF serves a phone any more".to_owned(),
        udm::Event::SmfRegistered { session, .. } => {
            format!("recorded which SMF serves session {session} of a phone")
        }
        udm::Event::SmfDeregistered { session, .. } => {
            format!("recorded that session {session} of a phone is gone")
        }
        udm::Event::Refused(error) => format!("refused a request: {error:?}"),
        udm::Event::Ignored => "ignored a message that it does not expect".to_owned(),
    }
}

/// Goes on after "because".
const fn why_this_upf(reason: smf::UpfReason) -> &'static str {
    match reason {
        smf::UpfReason::OnlyOneInReach => "no other one for the slice has a way to the gNB",
        smf::UpfReason::OnlyOneWorking => "it cannot use the others",
        smf::UpfReason::OnlyOneWithAddresses => "the others have no address left",
        smf::UpfReason::OnlyOneNotFull => {
            "the others, or UPFs on the way there, have too much to do"
        }
        smf::UpfReason::OnlyOneNotSpare => "the others are spares",
        smf::UpfReason::Nearest => "it is the nearest",
        smf::UpfReason::FewestSessions => "it then has the fewest sessions for its weight",
    }
}

/// What to add to the text about a data session with flows of their own.
fn own_flows(flows: &[smf::OwnFlow]) -> String {
    // Others say only the number.
    let names = flows
        .iter()
        .map(|flow| format!("{} (flow {})", flow.name, flow.flow));
    let names: Vec<_> = names.collect();
    match &names[..] {
        [] => String::new(),
        [name] => format!(", and a flow of its own for {name}"),
        [others @ .., last] => {
            let others = others.join(", ");
            format!(", and flows of their own for {others} and {last}")
        }
    }
}

/// Leaves out which subscriber it is about.
#[expect(clippy::too_many_lines, reason = "a table with one entry per event")]
fn smf_event(event: &smf::Event, names: &BTreeMap<NodeId, String>) -> String {
    match event {
        smf::Event::PeerRestarted(peer) => peer_restarted(names, *peer),
        smf::Event::DataSessionOpened {
            session,
            address,
            flows,
            ..
        } => {
            let flows = own_flows(flows);
            format!("opened session {session} of a phone with address {address}{flows}")
        }
        smf::Event::DataSessionWaits { session, .. } => {
            format!("lets session {session} of a phone wait for a UPF that restarted")
        }
        smf::Event::DataSessionNotCounted { session, .. } => format!(
            "lets session {session} of a phone in without knowing whether its slice has room, because nobody answers"
        ),
        smf::Event::DataSessionRefused { session, cause, .. } => {
            format!("refused session {session} of a phone: {cause:?}")
        }
        smf::Event::UpfChosen {
            session,
            upf,
            through,
            reason,
            ..
        } => {
            let reason = why_this_upf(*reason);
            let upf = name(names, *upf);
            let through: Vec<_> = through.iter().map(|upf| name(names, *upf)).collect();
            let through = match &through[..] {
                [] => String::new(),
                through => format!(", through {}", through.join(" and ")),
            };
            format!("chose {upf} for session {session} of a phone{through}, because {reason}")
        }
        smf::Event::NoUpf {
            session, reason, ..
        } => {
            let reason = match reason {
                smf::NoUpf::OutOfReach => "none for the slice has a way to the gNB",
                smf::NoUpf::NotWorking => "it cannot use any that has a way to the gNB",
                smf::NoUpf::NoAddresses => "those with a way to the gNB have no address left",
                smf::NoUpf::Full => {
                    "those with a way to the gNB, or others on it, have too much to do"
                }
            };
            format!("has no UPF for session {session} of a phone, because {reason}")
        }
        smf::Event::DataSessionReleased { session, .. } => {
            format!("ended session {session} of a phone")
        }
        smf::Event::DataSessionChanged {
            session,
            ambr,
            five_qi,
            priority,
            flows,
            ..
        } => {
            let (up, down) = (rate(ambr.uplink), rate(ambr.downlink));
            let five_qi = five_qi.get();
            let priority = priority.map_or_default(|it| format!(", priority {}", it.get()));
            let flows = own_flows(flows);
            format!(
                "changed session {session} of a phone to {up} up, {down} down, 5QI {five_qi}{priority}{flows}"
            )
        }
        smf::Event::DataSessionQuiet { session, .. } => {
            format!("gives the radio of session {session} of a phone back, because nothing comes")
        }
        smf::Event::GuaranteeChanged {
            session,
            name,
            is_kept,
            ..
        } => {
            let what = if *is_kept {
                "keeps again"
            } else {
                "no longer keeps"
            };
            format!(
                "learned that the gNB {what} the rate of {name} in session {session} of a phone"
            )
        }
        smf::Event::DataSessionNotChanged {
            session, reason, ..
        } => {
            let reason = match reason {
                ChangeFailure::Gnb(Some(ngap::Cause::RadioNetwork(
                    ngap::CauseRadioNetwork::ReleaseDueToPreEmption,
                ))) => {
                    return format!(
                        "changes session {session} of a phone once more, because the gNB ended a flow for a more important one"
                    );
                }
                ChangeFailure::Gnb(Some(cause)) => format!("the gNB refused: {cause}"),
                ChangeFailure::Gnb(None) => "the gNB did only a part of it".to_owned(),
                ChangeFailure::Phone(cause) => format!("the phone refused: {cause:?}"),
                ChangeFailure::Silence => "no answer".to_owned(),
            };
            format!("could not change session {session} of a phone: {reason}")
        }
        smf::Event::DataUsed {
            session,
            uplink,
            downlink,
            ..
        } => format!(
            "session {session} of a phone used {uplink} octets up and {downlink} down since the last report"
        ),
        smf::Event::NothingToRelease { session, .. } => {
            format!("could not end session {session} of a phone, because it does not have it")
        }
        smf::Event::NotForwarded {
            session, reason, ..
        } => {
            let reason = match reason {
                smf::NotForwarded::Busy => "the UPF could not be asked for a tunnel",
                smf::NotForwarded::TooSlow => "the UPF was too slow to make a tunnel",
                smf::NotForwarded::Refused => "the UPF refused to make a tunnel",
                smf::NotForwarded::Unusable => "the address for them cannot be used",
            };
            format!(
                "moves session {session} of a phone without the packets on their way, because {reason}"
            )
        }
        smf::Event::CannotProtect { session, .. } => format!(
            "has to end session {session} of a phone, because its gNB cannot protect the packets as required"
        ),
        smf::Event::LessProtected {
            session, protected, ..
        } => format!(
            "accepts that session {session} of a phone runs{}",
            unprotected(*protected)
        ),
        smf::Event::WrongProtection { session, told, .. } => {
            let told = told.map_or_else(|| "nothing".to_owned(), protection);
            format!(
                "corrects how the new gNB protects session {session} of a phone, for which that was told {told}"
            )
        }
        smf::Event::Associated(upf) => format!("can use {}", name(names, *upf)),
        smf::Event::NotAssociated { upf, reason } => {
            format!("cannot use {}: {}", name(names, *upf), n4_failure(reason))
        }
        smf::Event::AssociationLost { upf, reason } => {
            let reason = match reason {
                smf::Loss::Restarted => "it restarted".to_owned(),
                smf::Loss::Forgotten => "it does not know the SMF any more".to_owned(),
                smf::Loss::Failed(failure) => n4_failure(failure),
            };
            let upf = name(names, *upf);
            format!("lost {upf} and all sessions there: {reason}")
        }
        smf::Event::AssociationReleased(upf) => {
            format!("does not use {} any more", name(names, *upf))
        }
        smf::Event::SessionEstablished { session, .. } => {
            format!("has the tunnels of session {:#x} in the UPF", session.0)
        }
        smf::Event::SessionModified { session, .. } => {
            format!("changed session {:#x} in the UPF", session.0)
        }
        smf::Event::SessionDeleted(session) => {
            format!("deleted session {:#x} in the UPF", session.0)
        }
        smf::Event::AssociationRefused { upf, cause } => {
            format!(
                "was refused by {}, and tries again: {cause:?}",
                name(names, *upf)
            )
        }
        smf::Event::SessionRefused {
            session,
            operation,
            cause,
            rule,
        } => {
            let operation = match operation {
                smf::Operation::Establish => "create",
                smf::Operation::Modify => "change",
                smf::Operation::Delete => "delete",
            };
            format!(
                "could not {operation} session {:#x} in the UPF{}: {cause:?}",
                session.0,
                because_of(*rule)
            )
        }
        smf::Event::SessionLost(session) => {
            format!("lost session {:#x} in the UPF", session.0)
        }
        smf::Event::SessionReport { session, .. } => {
            format!("got a report of the UPF about session {:#x}", session.0)
        }
        smf::Event::NodeReport(_) => "got a report of the UPF about itself".to_owned(),
        smf::Event::Refused(cause) => format!("refused a request: {cause:?}"),
        smf::Event::Unreadable(error) => format!("got a message it cannot read: {error}"),
        smf::Event::Ignored => "ignored a message that it does not expect".to_owned(),
        smf::Event::NotSent(error) => format!("could not send a message: {error}"),
    }
}

fn upf_event(event: &upf::Event, names: &BTreeMap<NodeId, String>) -> String {
    match event {
        upf::Event::Associated(smf) => format!("works for {}", name(names, *smf)),
        upf::Event::SessionEstablished(session) => format!("created session {:#x}", session.0),
        upf::Event::SessionModified(session) => format!("changed session {:#x}", session.0),
        upf::Event::SessionDeleted(session) => format!("deleted session {:#x}", session.0),
        upf::Event::SessionInactive(session) => {
            format!("noticed that nothing comes in session {:#x}", session.0)
        }
        upf::Event::Dropped {
            session, reason, ..
        } => {
            let session = session.map(|session| format!(" of session {:#x}", session.0));
            format!(
                "dropped a packet{}: {}",
                session.unwrap_or_default(),
                dropped_by_upf(*reason)
            )
        }
        upf::Event::AboveRate {
            session,
            flow,
            way,
            amount,
            ..
        } => format!(
            "dropped {} {} the phone of session {:#x}, which may not {} more{}",
            size(*amount),
            from_or_for(*way),
            session.0,
            match way {
                rate::Way::Uplink => "send",
                rate::Way::Downlink => "receive",
            },
            flow.map_or_else(String::new, |flow| format!(" in flow {}", flow.get())),
        ),
        upf::Event::Stopped {
            session,
            way,
            amount,
            ..
        } => format!(
            "dropped {} {} the phone of session {:#x}, for which nothing may pass now",
            size(*amount),
            from_or_for(*way),
            session.0,
        ),
        upf::Event::UnreadableTunnelPacket(error) => {
            format!("got a tunnel packet it cannot read: {error}")
        }
        upf::Event::TunnelLost { teid, address } => {
            format!("learned that {address} does not know {}", tunnel(*teid))
        }
        upf::Event::PathMeasured {
            upf, round_trip, ..
        } => format!("measured {round_trip:?} to {} and back", name(names, *upf)),
        upf::Event::AssociationEnded {
            smf,
            reason,
            sessions,
        } => format!(
            "does not work for {} any more, because {}, and deleted {sessions} of its sessions",
            name(names, *smf),
            association_end(reason)
        ),
        upf::Event::Refused { cause, rule } => {
            format!("refused a request{}: {cause:?}", because_of(*rule))
        }
        upf::Event::Unreadable(error) => format!("got a message it cannot read: {error}"),
        upf::Event::Buffered { session, amount } => format!(
            "keeps {} for session {:#x} until the SMF says where to send them",
            size(*amount),
            session.0
        ),
        upf::Event::NotReported(session) => {
            format!("could not tell the SMF about session {:#x}", session.0)
        }
        upf::Event::Ignored => "ignored a message that it does not expect".to_owned(),
        upf::Event::NotSent(error) => format!("could not send a message: {error}"),
    }
}

fn association_end(reason: &upf::End) -> String {
    match reason {
        upf::End::Released => "that released the association".to_owned(),
        upf::End::Replaced => "that set up a new association".to_owned(),
        upf::End::Restarted => "that restarted".to_owned(),
        upf::End::Failed(failure) => n4_failure(failure),
    }
}

/// Why the other end of N4 is of no use.
fn n4_failure(failure: &pfcp::delivery::Failure) -> String {
    match failure {
        pfcp::delivery::Failure::Silence => "it does not answer".to_owned(),
        pfcp::delivery::Failure::Unreadable(error) => {
            format!("its answer cannot be read ({error})")
        }
        pfcp::delivery::Failure::Version => "it speaks another version of PFCP".to_owned(),
    }
}

fn because_of(rule: Option<FailedRuleId>) -> String {
    let (kind, number) = match rule {
        None => return String::new(),
        Some(FailedRuleId::Pdr(id)) => ("PDR", u32::from(id.0)),
        Some(FailedRuleId::Far(id)) => ("FAR", id.0),
        Some(FailedRuleId::Qer(id)) => ("QER", id.0),
        Some(FailedRuleId::Urr(id)) => ("URR", id.0),
        Some(FailedRuleId::Bar(id)) => ("BAR", u32::from(id.0)),
    };
    format!(" because of {kind} {number}")
}

const fn from_or_for(way: rate::Way) -> &'static str {
    match way {
        rate::Way::Uplink => "from",
        rate::Way::Downlink => "for",
    }
}

const fn dropped_by_upf(reason: upf::DropReason) -> &'static str {
    match reason {
        upf::DropReason::UnknownTunnel => "its tunnel does not exist",
        upf::DropReason::WrongSender => "its sender may not use that tunnel",
        upf::DropReason::NoMatch => "no rule is about it",
        upf::DropReason::Rule => "a rule says so",
        upf::DropReason::GateClosed => "nothing may pass in this direction",
        upf::DropReason::QuotaUsedUp => "the session has used up what it may",
        upf::DropReason::NotIpv4 => "it is not an IPv4 packet",
        upf::DropReason::NoRoute => "the UPF does not know where it should go",
        upf::DropReason::TooLong => "it does not fit in a tunnel",
        upf::DropReason::BufferFull => "too many packets of the session wait already",
        upf::DropReason::AllBuffersFull => "too many packets of all sessions wait already",
        upf::DropReason::NotWanted => "it waited, and nobody wants it any more",
    }
}

fn data_network_event(event: &data_network::Event, names: &BTreeMap<NodeId, String>) -> String {
    match event {
        data_network::Event::PingAnswered { from } => format!("answered a ping from {from}"),
        data_network::Event::TrafficReceived { from, amount } => {
            format!("got {} of traffic from {from}", size(*amount))
        }
        data_network::Event::TrafficOrdered { by } => {
            format!("sends {by} traffic from now on, as it asked")
        }
        data_network::Event::TrafficEnded { by } => {
            format!("ends a stream of traffic to {by}, as it asked")
        }
        data_network::Event::TrafficSent { to, amount } => {
            format!("sent {} of traffic to {to}", size(*amount))
        }
        data_network::Event::Dropped => {
            "dropped a packet that is neither a ping, traffic nor an order for it".to_owned()
        }
        data_network::Event::Unexpected { from } => {
            format!("dropped an unexpected message from {}", name(names, *from))
        }
    }
}

fn size(Amount { packets, octets }: Amount) -> String {
    let packets = match packets {
        1 => "1 packet".to_owned(),
        packets => format!("{packets} packets"),
    };
    format!("{packets} ({octets} octets)")
}

fn opened_session(
    session: PduSessionId,
    session_type: SessionType,
    address: Option<PduAddress>,
    dnn: Option<&Dnn>,
) -> String {
    let network = dnn.map(|dnn| format!(" to {}", dnn.as_str()));
    let address = address.map(|address| format!(" with address {}", show(address)));
    format!(
        "has data session {session} ({session_type:?}){}{}",
        network.unwrap_or_default(),
        address.unwrap_or_default()
    )
}

fn changed_session(session: PduSessionId, ambr: Ambr, flows: &[FlowDescription]) -> String {
    let flows = flows.iter().map(|flow| {
        let guaranteed = flow.rates.map(|rates| {
            let (down, up) = (rates.guaranteed_downlink, rates.guaranteed_uplink);
            format!(
                " and at least {} to it and {} from it",
                rate(down),
                rate(up)
            )
        });
        let guaranteed = guaranteed.unwrap_or_default();
        let number = flow.five_qi.get();
        format!(", flow {} with 5QI {number}{guaranteed}", flow.flow)
    });
    let flows: Vec<_> = flows.collect();
    format!(
        "has a changed data session {session}: up to {} to the phone and {} from it{}",
        rate(ambr.downlink),
        rate(ambr.uplink),
        flows.concat()
    )
}

/// In the largest unit that needs no fraction.
fn rate(rate: BitRate) -> String {
    let (mut rate, mut units) = (rate.get(), ["bit/s", "kbit/s", "Mbit/s", "Gbit/s"].iter());
    let mut unit = units.next();
    while rate >= 1000 && rate.is_multiple_of(1000) && units.len() > 0 {
        (rate, unit) = (rate / 1000, units.next());
    }
    format!("{rate} {}", unit.unwrap_or(&""))
}

/// What nobody does for the packets of a data session.
const fn unprotected(protected: Protected) -> &'static str {
    match (protected.integrity, protected.ciphering) {
        (true, true) => "",
        (false, true) => " without integrity protection",
        (true, false) => " without encryption",
        (false, false) => " without integrity protection and encryption",
    }
}

fn protection(wanted: TrafficProtection) -> String {
    let word = |wanted| match wanted {
        Protection::Required => "required",
        Protection::Preferred => "preferred",
        Protection::NotNeeded => "not needed",
    };
    format!(
        "integrity protection {} and encryption {}",
        word(wanted.integrity),
        word(wanted.ciphering)
    )
}

fn tunnel(teid: Teid) -> String {
    format!("tunnel {:#010x}", teid.0)
}

#[expect(clippy::too_many_lines, reason = "a table with one entry per event")]
fn gnb_event(event: &gnb::Event, names: &BTreeMap<NodeId, String>) -> String {
    let name = |id: &NodeId| name(names, *id);
    match event {
        gnb::Event::SetupComplete { amf } => format!("connected to AMF {}", amf.as_str()),
        gnb::Event::SetupRefused { cause, retry_after } => {
            let retry = match retry_after {
                Some(delay) => format!("tries again in {delay:?}"),
                None => "gives up".to_owned(),
            };
            format!("was refused by the AMF ({}) and {retry}", reason(*cause))
        }
        gnb::Event::XnSetUp { gnb } => format!("is connected to {} over Xn", name(gnb)),
        gnb::Event::XnRefused {
            gnb,
            cause,
            retry_after,
        } => {
            let reason = xn_reason(*cause);
            format!(
                "was turned down by {} on Xn ({reason}) and tries again in {retry_after:?}",
                name(gnb)
            )
        }
        gnb::Event::XnNotSetUp { gnb, cause } => {
            format!("turns {} down on Xn: {cause}", name(gnb))
        }
        gnb::Event::XnNotAnswered { gnb } => {
            format!("got no answer from {} on Xn and asks again", name(gnb))
        }
        gnb::Event::XnUndecodable { gnb, error } => {
            format!("got a message from {} it cannot read: {error}", name(gnb))
        }
        gnb::Event::ReportedByGnb { gnb, cause } => {
            format!("got an error from {}: {}", name(gnb), xn_reason(*cause))
        }
        gnb::Event::AmfLost => "lost the AMF".to_owned(),
        gnb::Event::Reset { cause } => format!("was reset by the AMF: {}", reason(*cause)),
        gnb::Event::SetupNotAnswered => {
            "was neither accepted nor refused by the AMF and asks again".to_owned()
        }
        gnb::Event::PhoneConnected { phone, .. } => format!("connected {}", name(phone)),
        gnb::Event::PhoneRests { phone } => format!("lets {} rest", name(phone)),
        gnb::Event::PhoneStillRests { phone } => {
            format!("lets {} go on resting", name(phone))
        }
        gnb::Event::RestingPhoneCalled { phone } => format!("calls {}, which rests", name(phone)),
        gnb::Event::PhoneResumed {
            phone, from: None, ..
        } => {
            format!("gave {}, which rested, its radio back", name(phone))
        }
        gnb::Event::PhoneResumed {
            phone,
            from: Some(gnb),
            ..
        } => format!("took over {}, which rested at {}", name(phone), name(gnb)),
        gnb::Event::RestingPhoneWanted { phone, from } => {
            format!("asks {} about {}, which rested", name(from), name(phone))
        }
        gnb::Event::RestingPhoneGone { phone, to } => {
            format!("gives {}, which rested, to {}", name(phone), name(to))
        }
        gnb::Event::PhoneNotResumed { phone } => {
            format!("cannot take {} back, which rested", name(phone))
        }
        gnb::Event::PhoneRejected { phone, wait: None } => format!("turned {} away", name(phone)),
        gnb::Event::PhoneRejected {
            phone,
            wait: Some(wait),
        } => format!("turned {} away, which has to wait {wait} s", name(phone)),
        gnb::Event::Full => "has as many phones as it takes".to_owned(),
        gnb::Event::Refused => "has no room for a phone".to_owned(),
        gnb::Event::Free => "has room for phones again".to_owned(),
        gnb::Event::FlowRefused {
            phone,
            session,
            flow,
            stays,
            importance,
            slice,
            full,
        } => {
            let of = phone
                .as_ref()
                .map_or_default(|phone| format!(" of {}", name(phone)));
            format!(
                "has no room{} for {} flow {flow} of data session {session}{of} is guaranteed, with priority {}",
                in_rate(*full, *slice),
                if *stays { "more than" } else { "what" },
                importance.get()
            )
        }
        gnb::Event::FlowEnded {
            phone,
            session,
            flow,
            importance,
            other,
            slice,
            full,
        } => format!(
            "ended flow {flow} of data session {session} of {}, with priority {}, to make room{} for one with {}",
            name(phone),
            importance.get(),
            in_rate(*full, *slice),
            other.get()
        ),
        gnb::Event::RateNotKept {
            full,
            phone,
            session,
            slice,
            flow,
            ..
        } => format!(
            "can no longer keep what flow {flow} of data session {session} of {} is guaranteed{}",
            name(phone),
            match full {
                gnb::Room::Cell => String::new(),
                gnb::Room::SliceRate => {
                    format!(", because its phone may not use that much in slice {slice}")
                }
            }
        ),
        gnb::Event::RateKeptAgain {
            phone,
            session,
            flow,
            ..
        } => format!(
            "keeps again what flow {flow} of data session {session} of {} is guaranteed",
            name(phone)
        ),

        gnb::Event::AmfOverloaded { reduction } => {
            let share = reduction.map_or("all".to_owned(), |percent| format!("{percent}% of the"));
            format!(
                "turns away {share} phones without priority, because the AMF has too much to do"
            )
        }
        gnb::Event::AmfRecovered => "takes all phones for the AMF again".to_owned(),
        gnb::Event::PhonePaged { phone } => format!("called {}", name(phone)),
        gnb::Event::PhoneContextSetUp { phone } => {
            format!("can serve {}", name(phone))
        }
        gnb::Event::PhoneLimited { phone, limit } => format!(
            "limits all data sessions of {} together to {} up, {} down",
            name(phone),
            rate(limit.uplink),
            rate(limit.downlink)
        ),
        gnb::Event::SessionSetUp {
            phone,
            session,
            wanted: _,
            protected,
        } => format!(
            "set up data session {session} of {}{}",
            name(phone),
            protected.map_or("", unprotected)
        ),
        gnb::Event::ProtectionChanged {
            phone,
            session,
            wanted,
            protected,
        } => {
            let session = format!("data session {session} of {}", name(phone));
            let wanted = protection(*wanted);
            match protected {
                Some(protected) => format!(
                    "learned that {session} has {wanted}, and serves it{}",
                    unprotected(*protected)
                ),
                None => format!("learned that {session} has {wanted}, and cannot do that"),
            }
        }
        gnb::Event::SessionNotSetUp {
            phone,
            session,
            cause,
        } => format!(
            "could not set up data session {session} of {}: {cause}",
            name(phone)
        ),
        gnb::Event::SessionModified { phone, session } => {
            format!("changed data session {session} of {}", name(phone))
        }
        gnb::Event::SessionNotModified {
            phone,
            session,
            cause,
        } => format!(
            "could not change data session {session} of {}: {cause}",
            name(phone)
        ),
        gnb::Event::SessionReleased { phone, session } => {
            format!("released data session {session} of {}", name(phone))
        }
        gnb::Event::HandoverRequested { phone, to, path } => {
            format!(
                "wants to hand {} over to {} over {path:?}",
                name(phone),
                name(to)
            )
        }
        gnb::Event::HandoverNotStarted { phone, to, why } => format!(
            "does not hand {} over to {}: {}",
            name(phone),
            name(to),
            no_handover(*why)
        ),
        gnb::Event::HandoverFailed { phone, cause } => {
            let cause = cause.map_or_else(|| reason(None), why_not);
            format!("keeps {}: {cause}", name(phone))
        }
        gnb::Event::PhoneSentAway { phone, to } => {
            format!("sent {} to {}", name(phone), name(to))
        }
        gnb::Event::PhoneExpected { ran_ue_id } => {
            format!("expects phone {} from another gNB", ran_ue_id.0)
        }
        gnb::Event::PhoneNotTaken { cause } => {
            format!("cannot take a phone from another gNB: {}", why_not(*cause))
        }
        gnb::Event::PhoneArrived { phone, ran_ue_id } => {
            format!("took over {} as phone {}", name(phone), ran_ue_id.0)
        }
        gnb::Event::PathSwitched { phone } => {
            format!("gets the packets for {} from the core now", name(phone))
        }
        gnb::Event::PhoneNotArrived { ran_ue_id } => {
            format!("waited in vain for phone {}", ran_ue_id.0)
        }
        gnb::Event::PhoneReleased { phone, reason, .. } => {
            format!("released {}: {}", name(phone), released(*reason))
        }
        gnb::Event::ReleaseNotAnswered { ran_ue_id } => format!(
            "got no answer from the AMF about a lost phone with number {} and forgot it",
            ran_ue_id.0
        ),
        gnb::Event::SecondGnbRequested { phone, gnb } => {
            format!("asks {} to serve {} too", name(gnb), name(phone))
        }
        gnb::Event::SecondGnbNotAdded { phone, gnb, cause } => format!(
            "does not get {} as second gNB of {}: {}",
            name(gnb),
            name(phone),
            xn_reason(*cause)
        ),
        gnb::Event::SecondGnbAdded { phone, gnb } => {
            format!("shares {} with {}", name(phone), name(gnb))
        }
        gnb::Event::SecondGnbChanged { phone, gnb } => {
            format!("changed what {} does for {}", name(gnb), name(phone))
        }
        gnb::Event::SecondGnbNotChanged { phone, gnb, cause } => format!(
            "could not change all that {} does for {}: {}",
            name(gnb),
            name(phone),
            xn_reason(*cause)
        ),
        gnb::Event::SecondGnbReleased { phone, gnb } => {
            format!("no longer shares {} with {}", name(phone), name(gnb))
        }
        gnb::Event::PathMoved {
            phone,
            session,
            gnb,
        } => format!(
            "had the packets of data session {} of {} sent straight to {}",
            session.get(),
            name(phone),
            name(gnb)
        ),
        gnb::Event::PathNotMoved { phone, session } => format!(
            "could not move the packets of data session {} of {}, because the core refused or did not answer",
            session.get(),
            name(phone)
        ),
        gnb::Event::SecondGnbNotAnswered { gnb } => {
            format!(
                "waited in vain for {} to end a second connection",
                name(gnb)
            )
        }
        gnb::Event::CommandIgnored { phone } => {
            format!(
                "changed nothing for {}, because it has no second gNB or one that already ends",
                name(phone)
            )
        }
        gnb::Event::GuestExpected { gnb } => format!("expects a phone of {}", name(gnb)),
        gnb::Event::GuestNotTaken { gnb, cause } => {
            format!("cannot serve a phone of {}: {cause}", name(gnb))
        }
        gnb::Event::GuestArrived { phone } => format!("is the second gNB of {}", name(phone)),
        gnb::Event::GuestChanged { gnb } => {
            format!("changed what it does for a phone of {}", name(gnb))
        }
        gnb::Event::GuestNotChanged { gnb, cause } => format!(
            "goes on with a phone of {} as before: {}",
            name(gnb),
            xn_reason(*cause)
        ),
        gnb::Event::GuestLeft { gnb, phone: None } => {
            format!("no longer expects a phone of {}", name(gnb))
        }
        gnb::Event::GuestLeft {
            gnb,
            phone: Some(phone),
        } => format!("no longer serves {} for {}", name(phone), name(gnb)),
        gnb::Event::Unexpected { from } => {
            format!("dropped an unexpected message from {}", name(from))
        }
        gnb::Event::ArrivalRefused { phone } => {
            format!(
                "refused {}, which does not have the key of the phone that it claims to be",
                name(phone)
            )
        }
        gnb::Event::Undecodable(error) => format!("got a message it cannot read: {error}"),
        gnb::Event::WrongPhone(cause) => {
            format!("got a message for a phone it does not know: {cause}")
        }
        gnb::Event::ReportedByAmf(cause) => {
            format!("got an error from the AMF: {}", reason(*cause))
        }
        gnb::Event::Unsendable(error) => format!("could not send a message: {error}"),
        gnb::Event::PacketDropped(reason) => {
            format!("dropped a packet: {}", dropped_by_gnb(*reason))
        }
        gnb::Event::AboveRate {
            phone,
            session,
            way,
            rate,
            amount,
            slice,
        } => format!(
            "dropped {} {} {} in data session {session}: {}",
            size(*amount),
            from_or_for(*way),
            name(phone),
            match rate {
                gnb::Rate::Phone => "the phone may not use more".to_owned(),
                gnb::Rate::Sessions => "all its data sessions together may not use more".to_owned(),
                gnb::Rate::Flow(flow) => format!("flow {flow} may not use more"),
                gnb::Rate::Slice => format!(
                    "the phone may not use more in {}",
                    slice.map_or_else(|| "this slice".to_owned(), |slice| format!("slice {slice}"))
                ),
            }
        ),
        gnb::Event::UnreadableTunnelPacket(error) => {
            format!("got a tunnel packet it cannot read: {error}")
        }
        gnb::Event::TunnelEnded(teid) => about_tunnel("learned that nothing more comes in", *teid),
        gnb::Event::TunnelNotEnded(teid) => about_tunnel("waits no longer for the end of", *teid),
        gnb::Event::TunnelLost(teid) => {
            about_tunnel("learned that the other end does not know", *teid)
        }
    }
}

fn released(why: gnb::ReleaseReason) -> String {
    match why {
        gnb::ReleaseReason::Command(cause) => {
            return format!("the AMF wanted it ({})", reason(cause));
        }
        gnb::ReleaseReason::PhoneLost => "the phone dropped the connection",
        gnb::ReleaseReason::PhoneSilent => "nothing was heard of the phone any more",
        gnb::ReleaseReason::NotReached => "it rested, and nothing was heard of it any more",
        gnb::ReleaseReason::MissedRest => "it went on although it should rest",
        gnb::ReleaseReason::Reconnected => "the phone connected again",
        gnb::ReleaseReason::Mismatch => "the AMF knows it by other numbers",
        gnb::ReleaseReason::NotAccepted => "the AMF did not accept its first message",
        gnb::ReleaseReason::Reset => "the AMF reset the connection",
        gnb::ReleaseReason::AmfLost => "the AMF is lost",
        gnb::ReleaseReason::HandoverExpired => "nobody said in time that it arrived at its new gNB",
        gnb::ReleaseReason::HandedOver => "it is at another gNB now",
        gnb::ReleaseReason::PathNotSwitched => "the core did not send its packets here",
    }
    .to_owned()
}

/// Where a guaranteed rate has no room, if it is not the cell.
fn in_rate(full: gnb::Room, slice: Snssai) -> String {
    match full {
        gnb::Room::Cell => String::new(),
        gnb::Room::SliceRate => format!(" in the rate of its phone in slice {slice}"),
    }
}

const fn dropped_by_gnb(reason: gnb::DropReason) -> &'static str {
    match reason {
        gnb::DropReason::UnknownSession => "the phone has no such data session",
        gnb::DropReason::UnknownTunnel => "its tunnel does not exist",
        gnb::DropReason::UnknownFlow => "it is in no flow of its data session",
        gnb::DropReason::NoRoute => "the gNB does not know the UPF of its tunnel",
        gnb::DropReason::TooLong => "it does not fit in a tunnel",
        gnb::DropReason::BetweenGnbs => "the phone is between two gNBs",
        gnb::DropReason::NotSent => "the phone left before it was sent",
        gnb::DropReason::Resting => "too many wait for the phone, which rests",
        gnb::DropReason::NotReached => "the phone, which rested, did not come",
    }
}

const fn encryption(algorithm: NasAlgorithm) -> &'static str {
    match algorithm {
        NasAlgorithm::Null => "without encryption",
        NasAlgorithm::Aes => "with encryption",
    }
}

fn changed_slices(slices: &[Snssai]) -> String {
    if slices.is_empty() {
        "lost all its slices, and has to register again".to_owned()
    } else {
        format!("may use {} from now on", all_slices(slices))
    }
}

fn all_slices(slices: &[Snssai]) -> String {
    list(slices.iter().map(|slice| format!("slice {slice}")))
}

fn about_tunnel(what: &str, teid: Teid) -> String {
    format!("{what} {}", tunnel(teid))
}

fn refused_slices(slices: &[RefusedSlice]) -> String {
    let slices = slices.iter().map(|refused| {
        let reason = match refused.reason {
            SliceRefusal::NotInNetwork => "in this network",
            SliceRefusal::NotInArea => "in this area",
            SliceRefusal::NotAuthenticated => "without authentication",
            SliceRefusal::TooManyPhones { .. } => "while it is full",
        };
        format!("slice {} {reason}", refused.slice)
    });
    list(slices)
}

#[expect(clippy::too_many_lines, reason = "a table with one entry per event")]
fn phone_event(event: &ue::Event, names: &BTreeMap<NodeId, String>) -> Option<String> {
    Some(match event {
        // Like the measurements of the network, there are too many.
        ue::Event::Measured { .. } => return None,
        ue::Event::NetworkAuthenticated => "believes the network and answers it".to_owned(),
        ue::Event::ChallengeRefused(cause) => refused_challenge(&format!("{cause:?}")),
        ue::Event::EapChallengeRefused(refusal) => refused_challenge(eap_refusal(*refusal)),
        ue::Event::Secured { ciphering } => {
            let how = encryption(*ciphering);
            format!("protects its messages from now on, {how}")
        }
        ue::Event::SecurityRefused(cause) => {
            format!("refuses to protect its messages in this way: {cause:?}")
        }
        ue::Event::Registered { guti: Some(guti) } => format!("is registered as {guti}"),
        ue::Event::Registered { guti: None } => "is registered".to_owned(),
        ue::Event::SlicesRefused(slices) => format!("may not use {}", refused_slices(slices)),
        ue::Event::SlicesChanged(slices) => changed_slices(slices),
        ue::Event::RegistrationFailed(failure) => format!("could not register: {failure}"),
        ue::Event::WillRetry { after } => format!("will try to register again in {after:?}"),
        ue::Event::WillOpenAgain { session, after } => {
            format!("will ask for data session {session} again in {after:?}")
        }
        ue::Event::NoRoom { after } => format!("will ask for a connection again in {after:?}"),
        ue::Event::CoreIsBusy { after } => {
            format!("will ask the core again in {after:?}, because it has too much to do")
        }
        ue::Event::Disconnected(failure) => format!("dropped its connection: {failure}"),
        ue::Event::Rests => "rests".to_owned(),
        ue::Event::Resumed => "has its radio again".to_owned(),
        ue::Event::NotResumed => "rested, and cannot come back".to_owned(),
        ue::Event::Paged => "was called by the network".to_owned(),
        ue::Event::ServiceAccepted => "is served again".to_owned(),
        ue::Event::RegistrationUpdated => "updated its registration".to_owned(),
        ue::Event::RegistrationUpdateFailed(failure) => {
            format!("could not update its registration: {failure}")
        }
        ue::Event::ServiceRejected(cause) => {
            format!("is not served by the network any more: {cause:?}")
        }
        ue::Event::Deregistered(departure) => format!("is not registered any more: {departure}"),
        ue::Event::NothingToLeave => {
            "does not have to leave, because it is not registered".to_owned()
        }
        ue::Event::Untrusted => "dropped a message that it cannot trust".to_owned(),
        ue::Event::Undecodable(error) => format!("got a message it cannot read: {error}"),
        ue::Event::Unexpected { from } => {
            format!("dropped an unexpected message from {}", name(names, *from))
        }
        ue::Event::ReportedByCore(cause) => format!("got an error from the core: {cause:?}"),
        ue::Event::NotSent(error) => format!("could not send a message: {error}"),
        ue::Event::SessionOpened {
            session,
            session_type,
            address,
            dnn,
        } => opened_session(*session, *session_type, *address, dnn.as_ref()),
        ue::Event::SessionChanged {
            session,
            ambr,
            flows,
        } => changed_session(*session, *ambr, flows),
        ue::Event::SessionNotChanged { session, cause } => {
            format!("did not let the core change data session {session}: {cause:?}")
        }
        ue::Event::SessionNotOpened {
            session,
            reason: ue::SessionFailure::Withdrawn,
        } => format!("does not want data session {session} any more, and will not ask for it"),
        ue::Event::SessionNotOpened { session, reason } => {
            format!("could not open data session {session}: {reason}")
        }
        ue::Event::SessionClosed { session, reason } => {
            format!("has no data session {session} any more: {reason}")
        }
        ue::Event::SessionNotClosed { session, reason } => {
            format!("could not close data session {session}: {reason}")
        }
        ue::Event::UndecodableSession(error) => {
            format!("got a message it cannot read: {error}")
        }
        ue::Event::ReportedBySmf { session, cause } => {
            format!("got an error from the core about data session {session}: {cause:?}")
        }
        ue::Event::PingAnswered { session, by, after } => {
            format!("got the answer of {by} to a ping in data session {session} after {after:?}")
        }
        ue::Event::PingNotAnswered { session, by } => {
            format!("got no answer from {by} to a ping in data session {session}")
        }
        ue::Event::PingNotSent { session, reason } => {
            format!("could not send a ping in data session {session}: {reason}")
        }
        ue::Event::BurstSent {
            session,
            stream,
            amount,
        } => {
            let size = size(*amount);
            format!("sent {size} of {stream} in data session {session}")
        }
        ue::Event::Behaves {
            behavior,
            part: None,
        } => format!("does this from now on: {behavior}"),
        ue::Event::Behaves {
            behavior,
            part: Some(part),
        } => format!("does this from now on, as usual in the part {part} of its day: {behavior}"),
        ue::Event::TrafficChanged { streams } if streams.is_empty() => {
            "has no traffic from now on".to_owned()
        }
        ue::Event::TrafficChanged { streams } => {
            format!("has this traffic from now on: {}", streams.join(", "))
        }
        ue::Event::TrafficOrdered { session, stream } => {
            format!("asked a host to send {stream} in data session {session}")
        }
        ue::Event::TrafficReceived {
            session,
            stream,
            amount,
        } => {
            let size = size(*amount);
            format!("got {size} of {stream} in data session {session}")
        }
        ue::Event::TrafficRepeated {
            session,
            stream,
            amount,
        } => {
            let size = size(*amount);
            format!("got {size} of {stream} again in data session {session}")
        }
        ue::Event::TrafficTooLate {
            session,
            stream,
            amount,
        } => {
            let size = size(*amount);
            format!(
                "got {size} of {stream} in data session {session}, too late to know whether it is a copy"
            )
        }
        ue::Event::BurstNotSent {
            session,
            stream,
            reason,
        } => format!("could not send traffic of {stream} in data session {session}: {reason}"),
        ue::Event::UsesSecondGnb { gnb } => format!("uses {} too", name(names, *gnb)),
        ue::Event::LostSecondGnb => "lost its second gNB".to_owned(),
        ue::Event::HandedOver { to } => format!("moves to {}", name(names, *to)),
        ue::Event::Moves { from, to } => format!("leaves {from} for {to}"),
        ue::Event::NotMoved => "cannot move, because it has no place".to_owned(),
        ue::Event::NotArrived { at } => format!("got no answer from {}", name(names, *at)),
        ue::Event::Vanished => "vanished without a word".to_owned(),
        ue::Event::RadioLinkFailed { at } => {
            format!(
                "lost its connection, because it hears nothing of {}",
                name(names, *at)
            )
        }
        ue::Event::NoCell => "hears no gNB that it may use".to_owned(),
        ue::Event::CellFound { at } => format!("hears {} again", name(names, *at)),
        ue::Event::CameBack => "is back after it vanished".to_owned(),
        ue::Event::NotHeard => "did not hear that, because it vanished or hears no gNB".to_owned(),
        ue::Event::Misbehaves(how) => format!("starts to {}", misbehavior(*how)),
        ue::Event::NothingToReplay => "has sent nothing that it could replay".to_owned(),
        ue::Event::AboveRate {
            session, amount, ..
        } => format!(
            "did not send {}, because data session {session} may not send more",
            size(*amount)
        ),
        ue::Event::PacketDropped { session } => {
            format!("dropped a packet that it did not expect in data session {session}")
        }
    })
}

fn refused_challenge(why: &str) -> String {
    format!("does not accept the challenge of the network: {why}")
}

fn eap_refusal(refusal: ue::EapRefusal) -> &'static str {
    match refusal {
        ue::EapRefusal::NotAccepted => "its home network did not make it, or not for this network",
        ue::EapRefusal::WrongSequenceNumber => "its sequence number does not fit",
        ue::EapRefusal::Unusable => "it cannot be read, or was changed on the way",
    }
}

/// An IPv6 address is not complete yet, so this shows the link-local one
/// (TS 24.501 §9.11.4.10).
fn show(address: PduAddress) -> String {
    let link_local = |identifier: [u8; 8]| {
        let bits = 0xFE80 << 112 | u128::from(u64::from_be_bytes(identifier));
        Ipv6Addr::from_bits(bits)
    };
    match address {
        PduAddress::V4(v4) => v4.to_string(),
        PduAddress::V6(v6) => link_local(v6).to_string(),
        PduAddress::V4v6(v4, v6) => format!("{v4} and {}", link_local(v6)),
    }
}

fn reason(cause: Option<ngap::Cause>) -> String {
    given(cause)
}

fn xn_reason(cause: Option<xnap::Cause>) -> String {
    given(cause)
}

fn why_not(cause: gnb::HandoverCause) -> String {
    match cause {
        gnb::HandoverCause::N2(cause) => cause.to_string(),
        gnb::HandoverCause::Xn(cause) => cause.to_string(),
    }
}

fn given(cause: Option<impl fmt::Display>) -> String {
    cause.map_or_else(|| "no reason given".to_owned(), |cause| cause.to_string())
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::{
        nas::sm::SmCause,
        session::{FiveQi, FlowRates},
    };
    use rusty_core_node::{Observer, RunEvent, Time};
    use rusty_core_scenario::Scenario;
    use rusty_core_setup::{AnyNode, Simulation};
    use rusty_core_types::Qfi;
    use rusty_core_ue::{Event, SessionEnd, SessionFailure};

    use super::*;

    /// What was added.
    struct Said(Vec<String>);

    impl Observer<AnyNode> for Said {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, rusty_core_setup::Event>) {
            if let EventKind::Reported(rusty_core_setup::Event::Changed(change)) = &event.kind {
                self.0.push(change_name(change));
            }
        }
    }

    /// How many events have a description, and how many do not.
    #[derive(Default)]
    struct Described([u32; 2]);

    impl Observer<AnyNode> for Described {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, crate::describe::Event>) {
            let text = describe(&event.kind, &BTreeMap::new(), &[]);
            let is_described = is_described(&event.kind);
            assert_eq!(is_described, text.is_some(), "{text:?}");
            self.0[usize::from(is_described)] += 1;
        }
    }

    #[test]
    fn tells_what_somebody_adds_to_a_run() {
        let yaml = include_str!("../../../../scenarios/one-ping.yaml");
        let mut playback = rusty_core_playback::Playback::new(yaml).unwrap();
        let added = "
phones:
  late: {supi: imsi-999700000000901, gnb: gnb-1}
  later: {supi: imsi-999700000000902, gnb: gnb-1}
timeline:
  begin: {at: 0s, who: late, do: register}
  cut: {at: 1s, who: gnb-1, do: disconnect}
";
        let mut said = Said(Vec::new());
        playback.change(added, &mut said).unwrap();
        let text = "somebody adds phones late, later; steps begin, cut";
        assert_eq!(said.0, [text]);
    }

    #[test]
    fn it_is_known_without_a_description_whether_there_is_one() {
        let mut described = Described::default();
        let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../scenarios");
        for file in std::fs::read_dir(directory).unwrap() {
            let yaml = std::fs::read_to_string(file.unwrap().path()).unwrap();
            let scenario = Scenario::parse(&yaml).unwrap();
            let mut simulation = Simulation::new(&scenario).unwrap();
            let end = Time::from_nanos(20_000_000_000);
            simulation.sim.run_until(end, &mut described);
        }
        assert!(described.0.iter().all(|&count| count > 100));
    }

    #[test]
    fn tells_the_guaranteed_rate_of_a_flow() {
        let rate = |kbps: u64| BitRate::new(kbps * 1000).unwrap();
        let ambr = Ambr {
            downlink: rate(2000),
            uplink: rate(1000),
        };
        let flow = FlowDescription {
            flow: Qfi::new(2).unwrap(),
            five_qi: FiveQi::new(1).unwrap(),
            rates: Some(FlowRates {
                guaranteed_downlink: rate(64),
                guaranteed_uplink: rate(32),
                maximum_downlink: rate(128),
                maximum_uplink: rate(96),
            }),
        };
        assert_eq!(
            changed_session(PduSessionId::new(1).unwrap(), ambr, &[flow]),
            "has a changed data session 1: up to 2 Mbit/s to the phone and 1 Mbit/s from it, \
             flow 2 with 5QI 1 and at least 64 kbit/s to it and 32 kbit/s from it"
        );
    }

    #[test]
    fn tells_which_stream_traffic_belongs_to() {
        let session = PduSessionId::new(2).unwrap();
        let stream: std::sync::Arc<str> = "video".into();
        let amount = Amount {
            packets: 3,
            octets: 4000,
        };
        for (event, text) in [
            (
                Event::BurstSent {
                    session,
                    stream: stream.clone(),
                    amount,
                },
                "sent 3 packets (4000 octets) of video in data session 2",
            ),
            (
                Event::TrafficChanged {
                    streams: vec![stream.clone(), "chat".into()],
                },
                "has this traffic from now on: video, chat",
            ),
            (
                Event::Behaves {
                    behavior: "rest".into(),
                    part: None,
                },
                "does this from now on: rest",
            ),
            (
                Event::Behaves {
                    behavior: "rest".into(),
                    part: Some("night".into()),
                },
                "does this from now on, as usual in the part night of its day: rest",
            ),
            (
                Event::TrafficChanged { streams: vec![] },
                "has no traffic from now on",
            ),
            (
                Event::TrafficOrdered {
                    session,
                    stream: stream.clone(),
                },
                "asked a host to send video in data session 2",
            ),
            (
                Event::TrafficReceived {
                    session,
                    stream: stream.clone(),
                    amount,
                },
                "got 3 packets (4000 octets) of video in data session 2",
            ),
            (
                Event::TrafficRepeated {
                    session,
                    stream: stream.clone(),
                    amount,
                },
                "got 3 packets (4000 octets) of video again in data session 2",
            ),
            (
                Event::TrafficTooLate {
                    session,
                    stream,
                    amount,
                },
                "got 3 packets (4000 octets) of video in data session 2, too late to know whether it is a \
                 copy",
            ),
        ] {
            assert_eq!(phone_event(&event, &BTreeMap::new()).as_deref(), Some(text));
        }
    }

    /// No scenario leads to some of these.
    #[test]
    fn tells_what_happens_to_data_sessions() {
        let session = PduSessionId::new(1).unwrap();
        let identifier = [0, 0, 0, 0, 0, 0, 0, 1];
        let opened = |session_type, address, dnn: Option<&str>| Event::SessionOpened {
            session,
            session_type,
            address,
            dnn: dnn.map(|dnn| dnn.parse().unwrap()),
        };
        let v4 = [10, 0, 0, 1].into();
        let cause = SmCause::NetworkFailure;
        for (event, text) in [
            (
                opened(SessionType::Ipv4, Some(PduAddress::V4(v4)), Some("ims")),
                "has data session 1 (Ipv4) to ims with address 10.0.0.1",
            ),
            (
                opened(SessionType::Ipv6, Some(PduAddress::V6(identifier)), None),
                "has data session 1 (Ipv6) with address fe80::1",
            ),
            (
                opened(
                    SessionType::Ipv4v6,
                    Some(PduAddress::V4v6(v4, identifier)),
                    None,
                ),
                "has data session 1 (Ipv4v6) with address 10.0.0.1 and fe80::1",
            ),
            (
                opened(SessionType::Ethernet, None, None),
                "has data session 1 (Ethernet)",
            ),
            (
                Event::SessionNotOpened {
                    session,
                    reason: SessionFailure::Rejected(cause),
                },
                "could not open data session 1: the network rejected it (NetworkFailure)",
            ),
            (
                Event::SessionChanged {
                    session,
                    ambr: Ambr {
                        downlink: BitRate::new(20_000_000).unwrap(),
                        uplink: BitRate::new(1_500_000).unwrap(),
                    },
                    flows: vec![FlowDescription {
                        flow: Qfi::new(1).unwrap(),
                        five_qi: FiveQi::new(8).unwrap(),
                        rates: None,
                    }],
                },
                "has a changed data session 1: up to 20 Mbit/s to the phone and 1500 kbit/s from \
                 it, flow 1 with 5QI 8",
            ),
            (
                Event::SessionNotChanged { session, cause },
                "did not let the core change data session 1: NetworkFailure",
            ),
            (
                Event::SessionClosed {
                    session,
                    reason: SessionEnd::Released(cause),
                },
                "has no data session 1 any more: the network released it (NetworkFailure)",
            ),
            (
                Event::SessionClosed {
                    session,
                    reason: SessionEnd::ReleasedWithFault(SmCause::InvalidMandatoryInformation),
                },
                "has no data session 1 any more: the network released it with a faulty command \
                 (InvalidMandatoryInformation)",
            ),
            (
                Event::SessionNotClosed {
                    session,
                    reason: SessionFailure::NotOpen,
                },
                "could not close data session 1: the session is not open",
            ),
        ] {
            assert_eq!(phone_event(&event, &BTreeMap::new()).as_deref(), Some(text));
        }
    }

    /// A network can have several.
    #[test]
    fn names_the_upf_that_cannot_be_used() {
        use rusty_core_codec::pfcp::delivery::Failure;

        let upf = NodeId::new(5, 1);
        let between = |number| NodeId::new(5, number);
        let names = BTreeMap::from([
            (upf, "edge".to_owned()),
            (between(2), "west".to_owned()),
            (between(3), "center".to_owned()),
        ]);
        let lost = |reason| smf::Event::AssociationLost { upf, reason };
        let (supi, session) = (
            "imsi-999700000000001".parse().unwrap(),
            PduSessionId::new(1).unwrap(),
        );
        for (event, text) in [
            (smf::Event::Associated(upf), "can use edge"),
            (
                smf::Event::UpfChosen {
                    supi,
                    session,
                    upf,
                    through: vec![],
                    reason: smf::UpfReason::Nearest,
                },
                "chose edge for session 1 of a phone, because it is the nearest",
            ),
            (
                smf::Event::UpfChosen {
                    supi,
                    session,
                    upf,
                    through: vec![between(2), between(3)],
                    reason: smf::UpfReason::OnlyOneInReach,
                },
                "chose edge for session 1 of a phone, through west and center, because no other one \
                 for the slice has a way to the gNB",
            ),
            (
                smf::Event::NoUpf {
                    supi,
                    session,
                    reason: smf::NoUpf::OutOfReach,
                },
                "has no UPF for session 1 of a phone, because none for the slice has a way to the gNB",
            ),
            (
                smf::Event::NotAssociated {
                    upf,
                    reason: Failure::Silence,
                },
                "cannot use edge: it does not answer",
            ),
            (
                lost(smf::Loss::Restarted),
                "lost edge and all sessions there: it restarted",
            ),
            (
                lost(smf::Loss::Forgotten),
                "lost edge and all sessions there: it does not know the SMF any more",
            ),
            (
                lost(smf::Loss::Failed(Failure::Silence)),
                "lost edge and all sessions there: it does not answer",
            ),
            (
                smf::Event::AssociationReleased(upf),
                "does not use edge any more",
            ),
        ] {
            assert_eq!(smf_event(&event, &names), text);
        }
    }

    #[test]
    fn says_how_gnbs_protect_a_session() {
        let (supi, session) = (
            "imsi-999700000000001".parse().unwrap(),
            PduSessionId::new(1).unwrap(),
        );
        for (event, text) in [
            (
                smf::Event::CannotProtect { supi, session },
                "has to end session 1 of a phone, because its gNB cannot protect the packets as \
                 required",
            ),
            (
                smf::Event::LessProtected {
                    supi,
                    session,
                    protected: Protected {
                        integrity: false,
                        ciphering: true,
                    },
                },
                "accepts that session 1 of a phone runs without integrity protection",
            ),
            (
                smf::Event::WrongProtection {
                    supi,
                    session,
                    told: None,
                },
                "corrects how the new gNB protects session 1 of a phone, for which that was told \
                 nothing",
            ),
            (
                smf::Event::WrongProtection {
                    supi,
                    session,
                    told: Some(TrafficProtection {
                        integrity: Protection::NotNeeded,
                        ciphering: Protection::Preferred,
                    }),
                },
                "corrects how the new gNB protects session 1 of a phone, for which that was told \
                 integrity protection not needed and encryption preferred",
            ),
        ] {
            assert_eq!(smf_event(&event, &BTreeMap::new()), text);
        }
    }

    fn own_flow((name, flow): (&str, u8)) -> smf::OwnFlow {
        smf::OwnFlow {
            priority: None,
            name: name.into(),
            flow: Qfi::new(flow).unwrap(),
            five_qi: FiveQi::new(80).unwrap(),
            rates: None,
        }
    }

    /// The output of a run is not the place for the identities of subscribers.
    #[test]
    fn data_sessions_in_the_core_do_not_name_the_subscriber() {
        let supi = "imsi-999700000000001".parse().unwrap();
        let session = PduSessionId::new(1).unwrap();
        let address = [10, 45, 0, 2].into();
        let cause = SmCause::NetworkFailure;
        for (event, text) in [
            (
                smf::Event::DataSessionOpened {
                    supi,
                    session,
                    address,
                    flows: vec![],
                },
                "opened session 1 of a phone with address 10.45.0.2",
            ),
            (
                smf::Event::DataSessionOpened {
                    supi,
                    session,
                    address,
                    flows: [("call", 2), ("game", 3)].map(own_flow).to_vec(),
                },
                "opened session 1 of a phone with address 10.45.0.2, and flows of their own for call (flow 2) and game (flow 3)",
            ),
            (
                smf::Event::DataSessionRefused {
                    supi,
                    session,
                    cause,
                },
                "refused session 1 of a phone: NetworkFailure",
            ),
            (
                smf::Event::DataSessionWaits { supi, session },
                "lets session 1 of a phone wait for a UPF that restarted",
            ),
            (
                smf::Event::DataSessionReleased { supi, session },
                "ended session 1 of a phone",
            ),
            (
                smf::Event::DataSessionQuiet { supi, session },
                "gives the radio of session 1 of a phone back, because nothing comes",
            ),
            (
                smf::Event::DataUsed {
                    supi,
                    session,
                    uplink: 1500,
                    downlink: 0,
                },
                "session 1 of a phone used 1500 octets up and 0 down since the last report",
            ),
            (
                smf::Event::NothingToRelease { supi, session },
                "could not end session 1 of a phone, because it does not have it",
            ),
            (
                smf::Event::NotForwarded {
                    supi,
                    session,
                    reason: smf::NotForwarded::TooSlow,
                },
                "moves session 1 of a phone without the packets on their way, because the UPF was too slow \
                 to make a tunnel",
            ),
        ] {
            assert_eq!(smf_event(&event, &BTreeMap::new()), text);
        }
        let given_up = amf::Event::SessionGivenUp { supi, session };
        assert_eq!(
            amf_event(&given_up, &BTreeMap::new()),
            "ended session 1 of a phone"
        );
        let silent = amf::Event::SmfSilent { supi, session };
        assert_eq!(
            amf_event(&silent, &BTreeMap::new()),
            "gave up session 1 of a phone, because the SMF does not answer"
        );
        let nothing = amf::Event::NothingToDeregister(supi);
        assert_eq!(
            amf_event(&nothing, &BTreeMap::new()),
            "could not remove a phone, because it is not registered"
        );
    }
}

#[cfg(test)]
mod protection_tests {
    use super::*;

    #[test]
    fn a_gnb_says_what_it_leaves_out() {
        let phone = NodeId::new(20, 1);
        let names = BTreeMap::from([(phone, "phone-1".to_owned())]);
        let session = PduSessionId::new(1).unwrap();
        let set_up = |integrity, ciphering| gnb::Event::SessionSetUp {
            phone,
            session,
            wanted: Some(TrafficProtection::default()),
            protected: Some(Protected {
                integrity,
                ciphering,
            }),
        };
        let changed = |protected| gnb::Event::ProtectionChanged {
            phone,
            session,
            wanted: TrafficProtection::default(),
            protected,
        };
        let full = Protected {
            integrity: true,
            ciphering: true,
        };
        for (event, text) in [
            (set_up(true, true), "set up data session 1 of phone-1"),
            (
                set_up(true, false),
                "set up data session 1 of phone-1 without encryption",
            ),
            (
                set_up(false, false),
                "set up data session 1 of phone-1 without integrity protection and encryption",
            ),
            (
                changed(Some(full)),
                "learned that data session 1 of phone-1 has integrity protection required and \
                 encryption required, and serves it",
            ),
            (
                changed(None),
                "learned that data session 1 of phone-1 has integrity protection required and \
                 encryption required, and cannot do that",
            ),
        ] {
            assert_eq!(gnb_event(&event, &names), text);
        }
    }
}
