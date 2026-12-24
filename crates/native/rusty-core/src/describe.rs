//! What to tell a person about an event.
//!
//! Of a message, this shows only its name and length.

use std::collections::BTreeMap;

use rusty_core_amf as amf;
use rusty_core_ausf as ausf;
use rusty_core_codec::{
    ngap,
    sbi::{Response, namf, nausf, nsmf, nudm},
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId};
use rusty_core_setup::{Event, Message, Timer};
use rusty_core_udm as udm;
use rusty_core_ue as ue;

use crate::sim::name;

/// One line, or `None` if the event says nothing that another one does not.
pub(crate) fn describe(
    kind: &EventKind<'_, Message, Timer, Event>,
    names: &BTreeMap<NodeId, String>,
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
        EventKind::Reported(Event::Udm(event)) => udm_event(event),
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
        Message::Namf(message) => match message {
            namf::Message::N1N2MessageTransfer(_) => "message transfer request",
            namf::Message::N1N2MessageTransferResponse(Response { result: Ok(_), .. }) => {
                "message transfer response"
            }
            namf::Message::N1N2MessageTransferResponse(Response { result: Err(_), .. }) => {
                "message transfer error"
            }
        }
        .to_owned(),
        Message::Nsmf(message) => match message {
            nsmf::Message::CreateSmContext(_) => "session request",
            nsmf::Message::CreateSmContextResponse(Response { result: Ok(_), .. }) => {
                "session response"
            }
            nsmf::Message::CreateSmContextResponse(Response { result: Err(_), .. }) => {
                "session error"
            }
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
        .to_owned(),
        Message::Nausf(message) => match message {
            nausf::Message::Authenticate(_) => "authentication request",
            nausf::Message::AuthenticateResponse(Response { result: Ok(_), .. }) => {
                "authentication challenge"
            }
            nausf::Message::AuthenticateResponse(Response { result: Err(_), .. }) => {
                "authentication error"
            }
            nausf::Message::Confirm(_) => "authentication confirmation request",
            nausf::Message::ConfirmResponse(Response { result: Ok(_), .. }) => {
                "authentication result"
            }
            nausf::Message::ConfirmResponse(Response { result: Err(_), .. }) => {
                "authentication confirmation error"
            }
        }
        .to_owned(),
        Message::Nudm(message) => match message {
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
        .to_owned(),
        Message::Uplink(gnb::Uplink::Connect { .. }) => "radio connection request".to_owned(),
        Message::Uplink(gnb::Uplink::Release) => "loss of the radio connection".to_owned(),
        Message::Uplink(gnb::Uplink::Nas(_)) | Message::Downlink(gnb::Downlink::Nas(_)) => {
            "NAS message".to_owned()
        }
        Message::Downlink(gnb::Downlink::Reject) => "radio connection reject".to_owned(),
        Message::Downlink(gnb::Downlink::Release) => "radio connection release".to_owned(),
        Message::Command(ue::Command::Register) => "command to register".to_owned(),
    }
}

fn amf_event(event: &amf::Event, names: &BTreeMap<NodeId, String>) -> String {
    match event {
        amf::Event::PhoneConnected { phone, gnb } => {
            format!(
                "gave a phone at {} the number {}",
                name(names, *gnb),
                phone.get()
            )
        }
        amf::Event::Authenticated(phone) => format!("authenticated phone {}", phone.get()),
        amf::Event::Recognized(phone) => {
            format!("recognized phone {} by its keys", phone.get())
        }
        amf::Event::Registered { phone, guti } => {
            format!("registered phone {} as {guti}", phone.get())
        }
        amf::Event::NotRegistered { phone, reason } => {
            format!("did not register phone {}: {reason:?}", phone.get())
        }
        amf::Event::PhoneSilent(phone) => {
            format!("got no answer from phone {} and gives up", phone.get())
        }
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
            format!("got a message for a phone it does not know: {cause:?}")
        }
        amf::Event::GnbAccepted(gnb) => {
            format!("accepted gNB {} of network {}", gnb.gnb, gnb.plmn)
        }
        amf::Event::GnbRefused { gnb, cause } => {
            format!("refused gNB {} of network {}: {cause:?}", gnb.gnb, gnb.plmn)
        }
        amf::Event::TransferRefused(error) => {
            format!("could not pass on a message of an SMF: {error:?}")
        }
        // Leaves out which subscriber it is about.
        amf::Event::SessionReleased { session, .. } => {
            format!("learned that session {session} of a phone is gone")
        }
        amf::Event::Unreadable(error) => format!("got a message it cannot read: {error}"),
        amf::Event::Ignored => "ignored a message that it does not handle yet".to_owned(),
        amf::Event::NotSent(error) => format!("could not send a message: {error}"),
        // Events contain no keys, see `Node::Event`.
        other => format!("{other:?}"),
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
        // Events contain no keys, see `Node::Event`.
        other => format!("{other:?}"),
    }
}

/// Leaves out which subscriber it is about.
fn udm_event(event: &udm::Event) -> String {
    match event {
        udm::Event::ChallengeMade(_) => "made a challenge".to_owned(),
        udm::Event::Resynchronized(_) => "goes on with the sequence number of the phone".to_owned(),
        udm::Event::ResultRecorded(result) if result.success => {
            "recorded a successful authentication".to_owned()
        }
        udm::Event::ResultRecorded(_) => "recorded a failed authentication".to_owned(),
        udm::Event::AmfRegistered { guami, .. } => {
            format!("recorded that AMF {guami} serves a phone")
        }
        udm::Event::SmfRegistered { session, .. } => {
            format!("recorded which SMF serves session {session} of a phone")
        }
        udm::Event::SmfDeregistered { session, .. } => {
            format!("recorded that session {session} of a phone is gone")
        }
        udm::Event::Refused(error) => format!("refused a request: {error:?}"),
        udm::Event::Ignored => "ignored a message that it does not expect".to_owned(),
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
        ue::Event::WillRetry { after } => format!("will try to register again in {after:?}"),
        ue::Event::Disconnected(failure) => format!("dropped its connection: {failure}"),
        ue::Event::Deregistered(failure) => format!("is not registered any more: {failure}"),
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
