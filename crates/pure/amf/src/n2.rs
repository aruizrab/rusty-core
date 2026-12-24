//! What the AMF and a gNB tell each other about phones (TS 38.413).

use rusty_core_codec::ngap::{
    self, AmfUeNgapId, Cause, CauseNas, CauseProtocol, CauseRadioNetwork, CriticalityDiagnostics,
    DownlinkNasTransport, ErrorIndication, InitialUeMessage, NasPdu, RanUeNgapId,
    UeContextReleaseCommand, UeNgapIds, UplinkNasTransport,
};
use rusty_core_node::{Ctx, NodeId};

use crate::{
    Amf, Event, Failure, Message,
    phones::{Connection, Step},
};

impl Amf {
    pub(crate) fn receive_ngap(&mut self, from: NodeId, octets: &[u8], ctx: &mut Ctx<'_, Self>) {
        let received = match ngap::Message::decode(octets) {
            Ok(received) => received,
            Err(error) => {
                if let Some(answer) = error.answer() {
                    // This setup failed, but it still erases an earlier one.
                    if matches!(answer, ngap::Message::NgSetupFailure(_)) {
                        self.forget_gnb(from, ctx);
                    }
                    send_ngap(from, &answer, ctx);
                }
                ctx.emit(|| Event::Unreadable(error));
                return;
            }
        };
        let ignored = received.ignored;
        match received.message {
            ngap::Message::NgSetupRequest(request) => {
                self.set_up_gnb(from, &request, ignored, ctx);
            }
            ngap::Message::InitialUeMessage(message) if self.gnbs.contains_key(&from) => {
                self.phone_connected(from, message, ignored, ctx);
            }
            ngap::Message::UplinkNasTransport(message) => {
                self.uplink_nas(from, &message, ignored, ctx);
            }
            // The phone answers the message inside the request, not the gNB.
            ngap::Message::InitialContextSetupResponse(response) => {
                self.identify(from, response.amf_ue_id, response.ran_ue_id, ctx);
            }
            ngap::Message::InitialContextSetupFailure(failure) => {
                let id = failure.amf_ue_id;
                if self.identify(from, id, failure.ran_ue_id, ctx) {
                    let reason = Failure::ContextNotSetUp(failure.cause);
                    ctx.emit(|| Event::NotRegistered { phone: id, reason });
                    self.release(id, CauseNas::Unspecified, ctx);
                }
            }
            // The last message about a phone, so wrong numbers get no answer (§10.6).
            ngap::Message::UeContextReleaseComplete(complete) => {
                let id = complete.amf_ue_id;
                match self.phones.identify(from, id, complete.ran_ue_id) {
                    Ok(()) => self.forget(id, ctx),
                    Err(_) => ctx.emit(|| Event::Ignored),
                }
            }
            ngap::Message::ErrorIndication(error) => self.error_reported(from, &error, ctx),
            _ => ctx.emit(|| Event::Ignored),
        }
    }

    fn phone_connected(
        &mut self,
        gnb: NodeId,
        message: InitialUeMessage,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let ran_id = message.ran_ue_id;
        let connection = Connection {
            gnb,
            ran_id,
            tracking_area: message.location.tai,
        };
        let id = self.phones.connect(connection, Step::Release);
        ctx.emit(|| Event::PhoneConnected { phone: id, gnb });
        report_ignored(gnb, id, ran_id, ignored, ctx);
        let NasPdu(octets) = message.nas;
        self.start_registration(id, &octets, ctx);
    }

    fn uplink_nas(
        &mut self,
        from: NodeId,
        message: &UplinkNasTransport,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (id, ran_id) = (message.amf_ue_id, message.ran_ue_id);
        if self.identify(from, id, ran_id, ctx) {
            report_ignored(from, id, ran_id, ignored, ctx);
            let NasPdu(octets) = &message.nas;
            self.receive_nas(id, octets, ctx);
        }
    }

    /// Returns whether a message is about a phone that is connected to this gNB. If it
    /// is not, reports that, and the message has to be dropped.
    fn identify(
        &mut self,
        gnb: NodeId,
        id: AmfUeNgapId,
        ran_id: RanUeNgapId,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let Err(error) = self.phones.identify(gnb, id, ran_id) else {
            return true;
        };
        let cause = Cause::RadioNetwork(error);
        send_error(gnb, id, ran_id, cause, None, ctx);
        ctx.emit(|| Event::WrongPhone(cause));
        // The number of this phone is no longer reliable (§10.6).
        if error == CauseRadioNetwork::InconsistentRemoteUeNgapId {
            self.forget(id, ctx);
        }
        false
    }

    /// If the numbers of a phone were wrong, both sides forget it (§10.6).
    fn error_reported(&mut self, from: NodeId, error: &ErrorIndication, ctx: &mut Ctx<'_, Self>) {
        let wrong_numbers = matches!(
            error.cause,
            Some(Cause::RadioNetwork(
                CauseRadioNetwork::UnknownLocalUeNgapId
                    | CauseRadioNetwork::InconsistentRemoteUeNgapId
            ))
        );
        let phone = error.amf_ue_id.filter(|id| {
            let connection = self.phones.connection(*id);
            connection.is_some_and(|connection| connection.gnb == from)
        });
        match phone {
            Some(id) if wrong_numbers => self.forget(id, ctx),
            _ => ctx.emit(|| Event::Ignored),
        }
    }

    /// Hands a NAS message to the gNB of a phone.
    pub(crate) fn send_nas(&self, id: AmfUeNgapId, nas: NasPdu, ctx: &mut Ctx<'_, Self>) {
        if let Some(connection) = self.phones.connection(id) {
            let message = DownlinkNasTransport {
                amf_ue_id: id,
                ran_ue_id: connection.ran_id,
                nas,
                allowed_slices: None,
            };
            send_ngap(connection.gnb, &message.into(), ctx);
        }
    }

    /// Tells the gNB to let a phone go. The AMF forgets it once the gNB did.
    pub(crate) fn release(&mut self, id: AmfUeNgapId, cause: CauseNas, ctx: &mut Ctx<'_, Self>) {
        let Some(connection) = self.phones.connection(id) else {
            return;
        };
        self.phones.set_step(id, Step::Release);
        let command = UeContextReleaseCommand {
            ue_ids: UeNgapIds::Pair {
                amf: id,
                ran: connection.ran_id,
            },
            cause: Some(Cause::Nas(cause)),
        };
        send_ngap(connection.gnb, &command.into(), ctx);
    }

    /// Erases an earlier setup of a gNB. A new one replaces what was agreed on, and
    /// ends the connections of all phones there (§8.7.1.1). The gNB dropped them as
    /// well, so it is not told to.
    pub(crate) fn forget_gnb(&mut self, gnb: NodeId, ctx: &mut Ctx<'_, Self>) {
        self.gnbs.remove(&gnb);
        for id in self.phones.at(gnb) {
            self.forget(id, ctx);
        }
    }

    /// Ends a connection. The keys of a registered phone stay, so that it can come back.
    fn forget(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        if self.phones.disconnect(id) {
            ctx.emit(|| Event::PhoneReleased(id));
        }
    }
}

/// Tells the gNB about elements that were ignored, if it wants to know. These messages
/// have no answer that could say so (§10.3.4.2).
fn report_ignored(
    gnb: NodeId,
    id: AmfUeNgapId,
    ran_id: RanUeNgapId,
    ignored: Option<CriticalityDiagnostics>,
    ctx: &mut Ctx<'_, Amf>,
) {
    if ignored.is_some() {
        let cause = Cause::Protocol(CauseProtocol::AbstractSyntaxErrorIgnoreAndNotify);
        send_error(gnb, id, ran_id, cause, ignored, ctx);
    }
}

fn send_error(
    gnb: NodeId,
    id: AmfUeNgapId,
    ran_id: RanUeNgapId,
    cause: Cause,
    diagnostics: Option<CriticalityDiagnostics>,
    ctx: &mut Ctx<'_, Amf>,
) {
    let error = ErrorIndication {
        amf_ue_id: Some(id),
        ran_ue_id: Some(ran_id),
        cause: Some(cause),
        diagnostics,
        s_tmsi: None,
    };
    send_ngap(gnb, &error.into(), ctx);
}

/// Returns whether the message could be sent.
pub(crate) fn send_ngap(to: NodeId, message: &ngap::Message, ctx: &mut Ctx<'_, Amf>) -> bool {
    match message.encode() {
        Ok(octets) => {
            ctx.send(to, Message::N2(octets));
            true
        }
        Err(error) => {
            ctx.emit(|| Event::NotSent(error));
            false
        }
    }
}
