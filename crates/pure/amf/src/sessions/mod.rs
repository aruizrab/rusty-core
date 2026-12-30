//! Data sessions: the AMF passes messages between the phone and its gNB on one side and
//! the SMF that serves the session on the other (TS 23.502 §4.3.2.2.1 and §4.3.4.2).
//!
//! It does not read what they say to each other. It knows which SMF serves which session
//! ([`contexts`]), and what the gNB was told about each ([`radio`]).

mod activation;
pub(crate) mod contexts;
mod downlink;
pub(crate) mod radio;
pub(crate) mod repeating;
mod restart;
mod uplink;

use rusty_core_codec::{
    nas::{GmmCause, NasContainer},
    sbi::{
        RequestId, namf,
        nsmf::{self, ReleaseError, SmContextRef, ToGnb, UpdateError},
    },
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{PduSessionId, Snssai, Supi};
use serde::{Deserialize, Serialize};

use crate::{Amf, Event};
pub(crate) use activation::{Activation, Wish};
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
    /// How that SMF wants to be told if the phone does not answer when it is called.
    notify: Option<SmContextRef>,
}

impl Delivery {
    /// Whether the gNB gets a tunnel for the data of the session.
    fn sets_up_user_plane(&self) -> bool {
        matches!(&self.gnb, Some(part) if matches!(part.command, ToGnb::SetUp(_)))
    }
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
            // The SMF knows now, or does not have the session any more.
            namf::Message::NotifyTransferFailureResponse(_) => {}
            namf::Message::N1N2MessageTransferResponse(_)
            | namf::Message::NotifyTransferFailure(_) => ctx.emit(|| Event::Ignored),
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
            nsmf::Message::CreateSmContextResponse(mut response) => {
                self.check_creation(from, &mut response, ctx);
                self.creation_answered(from, response, ctx);
            }
            nsmf::Message::UpdateSmContextResponse(response) => {
                if let Err(UpdateError { recovery_time, .. }) = response.result {
                    self.check_error(from, response.id, recovery_time, ctx);
                }
                self.update_answered(from, response, ctx);
            }
            nsmf::Message::ReleaseSmContextResponse(response) => {
                self.answered_by_smf(from, response.id, ctx);
                if let Err(ReleaseError { recovery_time, .. }) = response.result {
                    self.check_error(from, response.id, recovery_time, ctx);
                }
            }
            nsmf::Message::CreateSmContext(_)
            | nsmf::Message::UpdateSmContext(_)
            | nsmf::Message::ReleaseSmContext(_)
            | nsmf::Message::NotifySmContextStatusResponse(_) => ctx.emit(|| Event::Ignored),
        }
    }
}
