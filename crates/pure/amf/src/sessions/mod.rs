//! Data sessions: the AMF passes messages between the phone and its gNB on one side and
//! the SMF that serves the session on the other (TS 23.502 §4.3.2.2.1 and §4.3.4.2).
//!
//! It does not read what they say to each other. It knows which SMF serves which session
//! ([`contexts`]), and what the gNB was told about each ([`radio`]).

pub(crate) mod contexts;
mod downlink;
pub(crate) mod radio;
mod uplink;

use rusty_core_codec::{
    nas::{GmmCause, NasContainer},
    ngap::AmfUeNgapId,
    sbi::{
        RequestId, namf,
        nsmf::{self, ToGnb},
    },
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{PduSessionId, Snssai, Supi};
use serde::{Deserialize, Serialize};

use crate::{Amf, Event, phones::Reach};
use contexts::Owner;

/// Something about a session for a phone, for its gNB or for both.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Delivery {
    supi: Supi,
    session: PduSessionId,
    /// A session message for the phone.
    nas: Option<NasContainer>,
    /// Why the phone gets its own message back.
    cause: Option<GmmCause>,
    gnb: Option<GnbPart>,
    /// Whether a phone that is not connected does not need it.
    skip_if_idle: bool,
    /// The SMF that wants to know what became of it, and its question. `None` if it is
    /// the answer to a question of the AMF, or from the AMF itself.
    asked_by: Option<(NodeId, RequestId)>,
}

/// What the gNB has to do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct GnbPart {
    /// Who gets the answer.
    owner: Owner,
    slice: Snssai,
    command: ToGnb,
}

impl Amf {
    pub(crate) fn receive_namf(
        &mut self,
        from: NodeId,
        message: namf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match message {
            namf::Message::N1N2MessageTransfer(request) => {
                self.transfer_requested(from, request, ctx);
            }
            namf::Message::N1N2MessageTransferResponse(_) => ctx.emit(|| Event::Ignored),
        }
    }

    pub(crate) fn receive_nsmf(
        &mut self,
        from: NodeId,
        message: nsmf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match message {
            nsmf::Message::NotifySmContextStatus(request) => {
                self.session_gone(from, &request, ctx);
            }
            nsmf::Message::CreateSmContextResponse(response) => {
                self.creation_answered(from, response, ctx);
            }
            nsmf::Message::UpdateSmContextResponse(response) => {
                self.update_answered(from, response, ctx);
            }
            // The AMF has forgotten the session already.
            nsmf::Message::ReleaseSmContextResponse(_) => {}
            nsmf::Message::CreateSmContext(_)
            | nsmf::Message::UpdateSmContext(_)
            | nsmf::Message::ReleaseSmContext(_)
            | nsmf::Message::NotifySmContextStatusResponse(_) => ctx.emit(|| Event::Ignored),
        }
    }

    /// Ends the sessions of a phone that cannot come back.
    pub(crate) fn give_up_sessions_if_unknown(
        &mut self,
        id: AmfUeNgapId,
        supi: Option<Supi>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(supi) = supi
            && self.phones.reach(supi) == Reach::Unknown
        {
            self.give_up_sessions(id, supi, ctx);
        }
    }
}
