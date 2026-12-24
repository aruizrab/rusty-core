//! What to tell a person about an event.
//!
//! Messages can carry keys, so this shows no more of them than their name and
//! length.

use std::collections::BTreeMap;

use rusty_core_amf as amf;
use rusty_core_codec::ngap;
use rusty_core_crypto::NasAlgorithm;
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId};
use rusty_core_setup::{Event, Message, Timer};
use rusty_core_ue as ue;

use crate::sim::name;

/// One line, or `None` if the event says nothing that another one does not.
pub fn describe(
    kind: &EventKind<'_, Message, Timer, Event>,
    names: &BTreeMap<NodeId, String>,
) -> Option<String> {
    Some(match kind {
        EventKind::Sent { to, message } => {
            format!("sends {} to {}", message_name(message), name(names, *to))
        }
        EventKind::Lost(_) => "does not exist, so a message for it was lost".to_owned(),
        EventKind::Reported(Event::Amf(event)) => amf_event(event),
        EventKind::Reported(Event::Gnb(event)) => gnb_event(event, names),
        EventKind::Reported(Event::Phone(event)) => phone_event(event, names),
        EventKind::Reported(Event::Misdirected { from }) => {
            format!("cannot handle a message from {}", name(names, *from))
        }
        // The sender has already been shown sending it.
        EventKind::Input(_) | EventKind::TimerSet { .. } | EventKind::TimerCancelled { .. } => {
            return None;
        }
    })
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
        Message::Uplink(gnb::Uplink::Connect { .. }) => "radio connection request".to_owned(),
        Message::Uplink(gnb::Uplink::Nas(_)) | Message::Downlink(gnb::Downlink::Nas(_)) => {
            "NAS message".to_owned()
        }
        Message::Downlink(gnb::Downlink::Reject) => "radio connection reject".to_owned(),
        Message::Downlink(gnb::Downlink::Release) => "radio connection release".to_owned(),
        Message::Command(ue::Command::Register) => "command to register".to_owned(),
    }
}

fn amf_event(event: &amf::Event) -> String {
    match event {
        amf::Event::GnbAccepted(gnb) => {
            format!("accepted gNB {} of network {}", gnb.gnb, gnb.plmn)
        }
        amf::Event::GnbRefused { gnb, cause } => {
            format!("refused gNB {} of network {}: {cause:?}", gnb.gnb, gnb.plmn)
        }
        amf::Event::Unreadable(error) => format!("got a message it cannot read: {error}"),
        amf::Event::Ignored => "ignored a message that it does not handle yet".to_owned(),
        amf::Event::NotSent(error) => format!("could not send a message: {error}"),
        // Events contain no keys, see `Node::Event`.
        other => format!("{other:?}"),
    }
}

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
        gnb::Event::PhoneConnected { phone, .. } => format!("connected {}", name(phone)),
        gnb::Event::PhoneRejected { phone } => format!("turned {} away", name(phone)),
        gnb::Event::PhoneContextSetUp { phone } => {
            format!("can serve {}", name(phone))
        }
        gnb::Event::PhoneReleased { phone, reason, .. } => {
            format!("released {}: {reason:?}", name(phone))
        }
        gnb::Event::Unexpected { from } => {
            format!("dropped an unexpected message from {}", name(from))
        }
        gnb::Event::Undecodable(error) => format!("got a message it cannot read: {error}"),
        gnb::Event::WrongPhone(cause) => {
            format!("got a message for a phone it does not know: {cause:?}")
        }
        gnb::Event::ReportedByAmf(cause) => {
            format!("got an error from the AMF: {}", reason(*cause))
        }
        gnb::Event::Unsendable(error) => format!("could not send a message: {error}"),
    }
}

fn phone_event(event: &ue::Event, names: &BTreeMap<NodeId, String>) -> String {
    match event {
        ue::Event::NetworkAuthenticated => "believes the network and answers it".to_owned(),
        ue::Event::ChallengeRefused(cause) => {
            format!("does not accept the challenge of the network: {cause:?}")
        }
        ue::Event::Secured { ciphering } => {
            let how = match ciphering {
                NasAlgorithm::Null => "without encryption",
                NasAlgorithm::Aes => "with encryption",
            };
            format!("protects its messages from now on, {how}")
        }
        ue::Event::SecurityRefused(cause) => {
            format!("refuses to protect its messages in this way: {cause:?}")
        }
        ue::Event::Registered { guti: Some(guti) } => format!("is registered as {guti}"),
        ue::Event::Registered { guti: None } => "is registered".to_owned(),
        ue::Event::RegistrationFailed(failure) => format!("could not register: {failure}"),
        ue::Event::Untrusted => "dropped a message that it cannot trust".to_owned(),
        ue::Event::Undecodable(error) => format!("got a message it cannot read: {error}"),
        ue::Event::Unexpected { from } => {
            format!("dropped an unexpected message from {}", name(names, *from))
        }
        ue::Event::ReportedByCore(cause) => format!("got an error from the core: {cause:?}"),
        ue::Event::NotSent(error) => format!("could not send a message: {error}"),
    }
}

fn reason(cause: Option<ngap::Cause>) -> String {
    cause.map_or_else(
        || "no reason given".to_owned(),
        |cause| format!("{cause:?}"),
    )
}
