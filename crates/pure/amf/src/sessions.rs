//! What an SMF tells the AMF on its own: that it has something for a phone or its gNB,
//! and that a session is gone.

use alloc::{vec, vec::Vec};

use rusty_core_codec::{
    nas::{DlNasTransport, NasContainer},
    ngap::{
        self, AmfUeNgapId, NasPdu, PduSessionResourceReleaseCommand,
        PduSessionResourceSetupRequest, SessionItem, SessionToSetUp,
    },
    sbi::{
        namf::{self, N1N2MessageTransfer, Transferred},
        nsmf::{self, NotifySmContextStatus, ToGnb},
    },
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::PduSessionId;

use crate::{
    Amf, Event, Message,
    n2::send_ngap,
    phones::{Held, Reach},
};

impl Amf {
    pub(crate) fn receive_namf(
        &mut self,
        from: NodeId,
        message: namf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match message {
            namf::Message::N1N2MessageTransfer(request) => {
                self.transfer(Held { smf: from, request }, ctx);
            }
            namf::Message::N1N2MessageTransferResponse(_) => ctx.emit(|| Event::Ignored),
        }
    }

    pub(crate) fn receive_nsmf(
        &self,
        from: NodeId,
        message: nsmf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match message {
            nsmf::Message::NotifySmContextStatus(request) => {
                let NotifySmContextStatus { supi, session, .. } = request.operation;
                let result = if self.phones.reach(supi) == Reach::Unknown {
                    Err(nsmf::Error::ContextNotFound)
                } else {
                    ctx.emit(|| Event::SessionReleased { supi, session });
                    Ok(())
                };
                let response =
                    nsmf::Message::NotifySmContextStatusResponse(request.respond(result));
                ctx.send(from, Message::Nsmf(response));
            }
            nsmf::Message::CreateSmContext(_)
            | nsmf::Message::CreateSmContextResponse(_)
            | nsmf::Message::UpdateSmContext(_)
            | nsmf::Message::UpdateSmContextResponse(_)
            | nsmf::Message::ReleaseSmContext(_)
            | nsmf::Message::ReleaseSmContextResponse(_)
            | nsmf::Message::NotifySmContextStatusResponse(_) => ctx.emit(|| Event::Ignored),
        }
    }

    /// Handles what waited for a phone to switch to new keys.
    pub(crate) fn transfer_held(&mut self, held: Vec<Held>, ctx: &mut Ctx<'_, Self>) {
        for held in held {
            self.transfer(held, ctx);
        }
    }

    /// Sends what an SMF has for a phone or its gNB, and tells the SMF what became of it
    /// (TS 29.518 §5.2.2.3.1).
    fn transfer(&mut self, held: Held, ctx: &mut Ctx<'_, Self>) {
        let operation = &held.request.operation;
        let reach = self.phones.reach(operation.supi);
        let result = match reach {
            Reach::ChangingKeys(id) => return self.phones.hold(id, held),
            Reach::Registered(id) => self.pass_on(id, operation, ctx),
            Reach::Registering => Err(namf::Error::RegistrationOngoing),
            Reach::Idle => without_connection(operation),
            Reach::Unknown => Err(namf::Error::ContextNotFound),
        };
        if let Err(error) = result {
            ctx.emit(|| Event::TransferRefused(error));
        }
        let response = held.request.respond(result);
        let response = namf::Message::N1N2MessageTransferResponse(response);
        ctx.send(held.smf, Message::Namf(response));
        // These messages use up the counts of the keys too.
        if let Reach::Registered(id) = reach {
            self.renew_keys_if_needed(id, ctx);
        }
    }

    /// Sends it to a phone that is connected (TS 23.502 §4.3.2.2.1, step 12, and
    /// §4.3.4.2, step 4).
    fn pass_on(
        &mut self,
        id: AmfUeNgapId,
        operation: &N1N2MessageTransfer,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Transferred, namf::Error> {
        let session = operation.session;
        let connection = self.phones.connection(id);
        let connection = connection.ok_or(namf::Error::SystemFailure)?;
        let nas = match &operation.nas {
            Some(payload) => Some(
                self.wrap(id, session, payload, ctx)
                    .ok_or(namf::Error::SystemFailure)?,
            ),
            None => None,
        };
        let (amf_ue_id, ran_ue_id) = (id, connection.ran_id);
        let message: ngap::Message = match (&operation.gnb, nas) {
            (Some(ToGnb::SetUp(transfer)), nas) => PduSessionResourceSetupRequest {
                amf_ue_id,
                ran_ue_id,
                nas: None,
                sessions: vec![SessionToSetUp {
                    session,
                    // The phone gets it only if the gNB can set the session up
                    // (TS 38.413 §8.2.1.2).
                    nas,
                    slice: operation.slice,
                    transfer: transfer.clone(),
                }],
                // The subscription does not say how much a phone may send.
                ue_ambr: None,
            }
            .into(),
            (Some(ToGnb::Release(transfer)), nas) => PduSessionResourceReleaseCommand {
                amf_ue_id,
                ran_ue_id,
                nas,
                sessions: vec![SessionItem {
                    session,
                    transfer: transfer.clone(),
                }],
            }
            .into(),
            (None, Some(nas)) => {
                self.send_nas(id, nas, ctx);
                return Ok(Transferred::Initiated);
            }
            (None, None) => return Err(namf::Error::MandatoryIeMissing),
        };
        if send_ngap(connection.gnb, &message, ctx) {
            Ok(Transferred::Initiated)
        } else {
            Err(namf::Error::SystemFailure)
        }
    }

    /// Puts a session message in one of the AMF (TS 24.501 §5.4.5.3.2 a).
    fn wrap(
        &mut self,
        id: AmfUeNgapId,
        session: PduSessionId,
        payload: &NasContainer,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<NasPdu> {
        let message = DlNasTransport {
            session,
            payload: payload.clone(),
            cause: None,
            back_off: None,
        };
        self.protect(id, message, ctx)
    }
}

/// What the SMF learns if a phone is known but not connected (TS 29.518 §5.2.2.3.1.2).
/// The AMF does not page it.
const fn without_connection(operation: &N1N2MessageTransfer) -> Result<Transferred, namf::Error> {
    match operation.gnb {
        // This holds even if the message for the phone can be skipped. The specifications
        // disagree here: TS 23.502 §4.3.4.2 step 3b answers that the message was not
        // transferred, with no exception for a request that also has a part for the gNB.
        // TS 29.518 demands this error and only recommends that answer, and it defines the
        // protocol, so it wins. An SMF that releases a session must expect the error.
        Some(ToGnb::Release(_)) => Err(namf::Error::UeInCmIdle),
        None if operation.skip_if_idle => Ok(Transferred::Skipped),
        Some(ToGnb::SetUp(_)) | None => Err(namf::Error::UeNotReachable),
    }
}
