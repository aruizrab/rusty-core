//! What the AMF and a gNB tell each other about phones (TS 38.413).

use rusty_core_codec::ngap::{
    self, AmfUeNgapId, Cause, CauseMisc, CauseNas, CauseProtocol, CauseRadioNetwork,
    CriticalityDiagnostics, DownlinkNasTransport, DownlinkRanStatusTransfer, ErrorIndication,
    HandoverFailure, InitialContextSetupFailure, InitialUeMessage, NasPdu, NgReset, OverloadStart,
    OverloadStop, PathSwitchRequest, PduSessionResourceModifyIndication,
    PduSessionResourceModifyRequest, PduSessionResourceNotify, PduSessionResourceReleaseCommand,
    PduSessionResourceSetupRequest, RanUeNgapId, TriggeringMessage, UeContextModificationFailure,
    UeContextReleaseCommand, UeNgapIds, UplinkNasTransport,
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::Snssai;

use crate::{
    Amf, Event, Failure, Message, Timer,
    phones::{Connection, Step},
};

const WRONG_STATE: Cause = Cause::Protocol(CauseProtocol::MessageNotCompatibleWithReceiverState);

/// The longest message that the AMF takes from a phone that did not prove who it is, in octets.
/// It keeps some of them. Our choice, far more than any phone needs.
const MAX_NEW_MESSAGE: usize = 4096;

impl Amf {
    fn refuse_unreadable(
        &mut self,
        from: NodeId,
        error: ngap::DecodeError,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(answer) = error.answer() {
            // This setup failed, but it still erases an earlier one.
            if matches!(answer, ngap::Message::NgSetupFailure(_)) {
                self.lose_gnb(from, ctx);
            }
            send_ngap(from, &answer, ctx);
        }
        ctx.emit(|| Event::Unreadable(error));
    }

    pub(crate) fn receive_ngap(&mut self, from: NodeId, octets: &[u8], ctx: &mut Ctx<'_, Self>) {
        let received = match ngap::Message::decode(octets) {
            Ok(received) => received,
            Err(error) => return self.refuse_unreadable(from, error, ctx),
        };
        let ignored = received.ignored;
        match received.message {
            ngap::Message::NgSetupRequest(request) => {
                self.set_up_gnb(from, &request, ignored, ctx);
            }
            ngap::Message::NgReset(reset) if self.gnbs.contains_key(&from) => {
                self.reset(from, reset, ignored, ctx);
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
                self.context_not_set_up(from, &failure, ctx);
            }
            ngap::Message::UeContextModificationResponse(response) => {
                self.limit_changed(from, &response, ctx);
            }
            ngap::Message::UeContextModificationFailure(failure) => {
                self.limit_not_changed(from, &failure, ctx);
            }
            ngap::Message::RrcInactiveTransitionReport(report) => {
                self.rest_reported(from, &report, ctx);
            }
            ngap::Message::UeContextReleaseRequest(request) => {
                if self.identify(from, request.amf_ue_id, request.ran_ue_id, ctx) {
                    self.connection_lost(request.amf_ue_id, request.cause, ctx);
                }
            }
            // The last message about a phone, so wrong numbers get no answer (§10.6).
            ngap::Message::UeContextReleaseComplete(complete) => {
                self.released(from, complete.amf_ue_id, complete.ran_ue_id, ctx);
            }
            // What the gNB did not understand of the request changes nothing.
            ngap::Message::PduSessionResourceSetupResponse(response) => {
                if self.identify(from, response.amf_ue_id, response.ran_ue_id, ctx) {
                    self.sessions_set_up(response.amf_ue_id, response, ctx);
                }
            }
            ngap::Message::PduSessionResourceModifyResponse(response) => {
                if self.identify(from, response.amf_ue_id, response.ran_ue_id, ctx) {
                    self.sessions_modified(response.amf_ue_id, response, ctx);
                }
            }
            ngap::Message::PduSessionResourceReleaseResponse(response) => {
                if self.identify(from, response.amf_ue_id, response.ran_ue_id, ctx) {
                    self.sessions_released(response.amf_ue_id, response, ctx);
                }
            }
            ngap::Message::PduSessionResourceNotify(notify) => {
                self.notified(from, notify, ignored, ctx);
            }
            ngap::Message::PduSessionResourceModifyIndication(request) => {
                self.tunnels_to_move(from, request, in_answer(ignored), ctx);
            }
            ngap::Message::HandoverRequired(request) => {
                let id = request.amf_ue_id;
                if self.identify(from, id, request.ran_ue_id, ctx) {
                    self.handover_required(id, request, in_answer(ignored), ctx);
                }
            }
            ngap::Message::HandoverRequestAcknowledge(answer) => {
                self.handover_accepted(from, answer, ctx);
            }
            ngap::Message::HandoverFailure(failure) => self.handover_refused(from, &failure, ctx),
            ngap::Message::HandoverNotify(notify) => {
                let id = notify.amf_ue_id;
                if self.identify_and_report(from, (id, notify.ran_ue_id), ignored, ctx) {
                    self.phone_arrived(id, &notify, ctx);
                }
            }
            ngap::Message::UplinkRanStatusTransfer(transfer) => {
                let id = transfer.amf_ue_id;
                if self.identify_and_report(from, (id, transfer.ran_ue_id), ignored, ctx) {
                    self.pass_status_on(id, transfer.status, ctx);
                }
            }
            ngap::Message::HandoverCancel(cancel) => {
                self.handover_cancelled(from, &cancel, in_answer(ignored), ctx);
            }
            ngap::Message::PathSwitchRequest(request) if self.gnbs.contains_key(&from) => {
                self.path_switch_requested(from, request, in_answer(ignored), ctx);
            }
            ngap::Message::NasNonDeliveryIndication(message) => {
                self.not_delivered(from, message, ignored, ctx);
            }
            ngap::Message::ErrorIndication(error) => self.error_reported(from, &error, ctx),
            message => {
                refuse(from, &message, ctx);
                ctx.emit(|| Event::Ignored);
            }
        }
    }

    /// The gNB let sessions of a phone go by itself, or some of their flows, or cannot serve these as
    /// promised (TS 38.413 §8.2.4.2).
    fn notified(
        &mut self,
        from: NodeId,
        notify: PduSessionResourceNotify,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let id = notify.amf_ue_id;
        if self.identify_and_report(from, (id, notify.ran_ue_id), ignored, ctx) {
            self.flows_changed(id, notify.notified.unwrap_or_default(), ctx);
            self.sessions_let_go(id, notify.released.unwrap_or_default(), ctx);
        }
    }

    /// Identifies a phone by a message that has no answer, so that the gNB learns in an error what
    /// the AMF did not understand of it.
    fn identify_and_report(
        &mut self,
        from: NodeId,
        (id, ran_id): (AmfUeNgapId, RanUeNgapId),
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let is_known = self.identify(from, id, ran_id, ctx);
        if is_known {
            report_ignored(from, id, ran_id, ignored, ctx);
        }
        is_known
    }

    /// The gNB gave the connection to a phone up.
    fn released(
        &mut self,
        from: NodeId,
        id: AmfUeNgapId,
        ran_id: RanUeNgapId,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match self.phones.identify(from, id, ran_id) {
            Ok(()) => self.forget(id, ctx),
            Err(error) => {
                ctx.emit(|| Event::WrongPhone(Cause::RadioNetwork(error)));
                self.forget_named(from, Some(id), Some(ran_id), ctx);
            }
        }
    }

    /// The gNB cannot serve a phone. That can also come after the AMF was told that the phone is
    /// gone.
    fn context_not_set_up(
        &mut self,
        from: NodeId,
        failure: &InitialContextSetupFailure,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (id, cause) = (failure.amf_ue_id, failure.cause);
        if !self.identify(from, id, failure.ran_ue_id, ctx) || self.phones.is_released(id) {
            return;
        }
        let reason = Failure::ContextNotSetUp(cause);
        if self.phones.is_served(id) {
            ctx.emit(|| Event::ServiceFailed { phone: id, cause });
        } else {
            ctx.emit(|| Event::NotRegistered { phone: id, reason });
        }
        self.release(id, Cause::Nas(CauseNas::Unspecified), ctx);
    }

    fn phone_connected(
        &mut self,
        gnb: NodeId,
        message: InitialUeMessage,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let ran_id = message.ran_ue_id;
        let NasPdu(octets) = message.nas;
        let mut there = self.phones.named(gnb, None, Some(ran_id));
        if let Some(id) = there.find(|id| self.phones.has_accepted(*id, &octets)) {
            // A copy of the message that made this connection. SCTP makes none, but a fault can.
            ctx.emit(|| Event::UnexpectedNas(id));
            return;
        }
        // The gNB gives a number again only if it has forgotten the phone that had it.
        self.forget_named(gnb, None, Some(ran_id), ctx);
        if octets.len() > MAX_NEW_MESSAGE || self.is_full(gnb) && !self.is_known(&octets) {
            return self.turn_away(gnb, ran_id, ctx);
        }
        let connection = Connection {
            gnb,
            ran_id,
            tracking_area: message.location.tai,
        };
        let id = self.phones.connect(connection, Step::Release);
        ctx.emit(|| Event::PhoneConnected { phone: id, gnb });
        report_ignored(gnb, id, ran_id, ignored, ctx);
        self.receive_first(id, &octets, message.establishment_cause, ctx);
    }

    /// Whether no more phones can connect there that did not prove who they are.
    fn is_full(&self, gnb: NodeId) -> bool {
        self.config.limits.is_some_and(|limits| {
            let (there, total) = self.phones.new_phones(gnb);
            there >= limits.new_phones_at_gnb || total >= limits.new_phones
        })
    }

    /// Refuses a connection and forgets it at once. Nothing waits for the answer of the gNB, which
    /// is then about a phone that the AMF does not know.
    fn turn_away(&mut self, gnb: NodeId, ran_id: RanUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let command = UeContextReleaseCommand {
            ue_ids: UeNgapIds::Pair {
                amf: self.phones.new_id(),
                ran: ran_id,
            },
            cause: Some(Cause::Misc(CauseMisc::ControlProcessingOverload)),
        };
        send_ngap(gnb, &command.into(), ctx);
        ctx.emit(|| Event::PhoneTurnedAway(gnb));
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
            if self.phones.is_new(id) && octets.len() > MAX_NEW_MESSAGE {
                return ctx.emit(|| Event::UnexpectedNas(id));
            }
            self.receive_nas(id, octets, ctx);
        }
    }

    /// Returns whether a message is about a phone that is connected to this gNB. If it
    /// is not, reports that, and the message has to be dropped. Phones with one of the
    /// numbers lose their connection, because both sides do that (§10.6).
    pub(crate) fn identify(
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
        self.forget_named(gnb, Some(id), Some(ran_id), ctx);
        false
    }

    /// If the numbers of a phone were wrong, both sides forget it (§10.6).
    fn error_reported(&mut self, from: NodeId, error: &ErrorIndication, ctx: &mut Ctx<'_, Self>) {
        let cause = error.cause;
        ctx.emit(|| Event::ReportedByGnb { gnb: from, cause });
        let wrong_numbers = matches!(
            cause,
            Some(Cause::RadioNetwork(
                CauseRadioNetwork::UnknownLocalUeNgapId
                    | CauseRadioNetwork::InconsistentRemoteUeNgapId
            ))
        );
        if wrong_numbers {
            self.forget_named(from, error.amf_ue_id, error.ran_ue_id, ctx);
        }
    }

    /// Ends the connections of the phones at a gNB that have one of these numbers.
    pub(crate) fn forget_named(
        &mut self,
        gnb: NodeId,
        id: Option<AmfUeNgapId>,
        ran_id: Option<RanUeNgapId>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        for id in self.phones.named(gnb, id, ran_id) {
            self.forget(id, ctx);
        }
    }

    /// Lets a phone go because its gNB asks for it (§8.3.2.2). A phone that is only quiet stays if
    /// something waits for it (TS 23.502 §4.2.6, step 1). The gNB may ask again.
    fn connection_lost(&mut self, id: AmfUeNgapId, cause: Option<Cause>, ctx: &mut Ctx<'_, Self>) {
        let is_quiet = cause == Some(Cause::RadioNetwork(CauseRadioNetwork::UserInactivity));
        if is_quiet && self.phones.holds_something(id) {
            return;
        }
        if self.phones.is_left(id) {
            return self.expired(Timer::Release(id), ctx);
        }
        self.abort(id, Failure::ConnectionLost(cause), ctx);
        let unspecified = Cause::RadioNetwork(CauseRadioNetwork::Unspecified);
        self.release(id, cause.unwrap_or(unspecified), ctx);
    }

    /// Hands a NAS message to the gNB of a phone. Returns whether it could be sent.
    pub(crate) fn send_nas(&self, id: AmfUeNgapId, nas: NasPdu, ctx: &mut Ctx<'_, Self>) -> bool {
        self.send_nas_with_slices(id, nas, None, ctx)
    }

    /// The same, and tells the gNB which slices the phone may use from now on, if there are any
    /// (TS 38.413 §9.2.5.2).
    pub(crate) fn send_nas_with_slices(
        &self,
        id: AmfUeNgapId,
        nas: NasPdu,
        allowed_slices: Option<&[Snssai]>,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let Some(connection) = self.phones.connection(id) else {
            return false;
        };
        let message = DownlinkNasTransport {
            amf_ue_id: id,
            ran_ue_id: connection.ran_id,
            nas,
            // The list cannot be empty (§9.3.1.31).
            allowed_slices: allowed_slices
                .filter(|it| !it.is_empty())
                .map(<[_]>::to_vec),
        };
        send_ngap(connection.gnb, &message.into(), ctx)
    }

    /// Tells the gNB to let a phone go. The AMF forgets the connection once the gNB did, or
    /// does not answer.
    /// The keys of the phone stay, so that it can come back.
    pub(crate) fn release(&mut self, id: AmfUeNgapId, cause: Cause, ctx: &mut Ctx<'_, Self>) {
        if !self.phones.let_go(id, cause) {
            return;
        }
        self.connection_ends(id, cause, ctx);
        self.start_timer(id, &Step::Release, ctx);
        let held = self.phones.take_held(id);
        // It does not wait for the gNB, which may be too late or never answer.
        self.suspend_sessions(id, &held, ctx);
        self.command_release(id, cause, ctx);
        self.deliver_held(held, ctx);
    }

    /// Lets a connection go, because its phone has a newer one. If there is no room, nothing waits
    /// for the gNB. Otherwise a phone that connects again and again could fill the memory.
    pub(crate) fn replace(&mut self, old: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        self.phones.count_as_new(old);
        let gnb = self.phones.connection(old).map(|connection| connection.gnb);
        let is_full = gnb.is_some_and(|gnb| self.is_full(gnb));
        self.release(old, Cause::Nas(CauseNas::NormalRelease), ctx);
        if is_full {
            self.forget(old, ctx);
        }
    }

    /// Sends the command to let a phone go (§8.3.3.2), for the first time or again.
    pub(crate) fn command_release(&self, id: AmfUeNgapId, cause: Cause, ctx: &mut Ctx<'_, Self>) {
        let Some(connection) = self.phones.connection(id) else {
            return;
        };
        let command = UeContextReleaseCommand {
            ue_ids: UeNgapIds::Pair {
                amf: id,
                ran: connection.ran_id,
            },
            cause: Some(cause),
        };
        send_ngap(connection.gnb, &command.into(), ctx);
    }

    /// Ends a connection. The keys and the sessions of a registered phone stay, so that it
    /// can come back.
    pub(crate) fn forget(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        self.abort(id, Failure::ConnectionLost(None), ctx);
        let lost = Cause::RadioNetwork(CauseRadioNetwork::RadioConnectionWithUeLost);
        self.connection_ends(id, lost, ctx);
        if let Some(timer) = self.phones.set_deadline(id, None) {
            ctx.cancel_timer(timer);
        }
        let held = self.phones.take_held(id);
        let supi = self.phones.supi(id);
        self.suspend_sessions(id, &held, ctx);
        for _ in self.phones.take_not_delivered(id) {
            ctx.emit(|| Event::NotRepeated(id));
        }
        if self.phones.disconnect(id) {
            ctx.emit(|| Event::PhoneReleased(id));
        }
        if let Some(supi) = supi {
            self.watch(supi, ctx);
            self.page_again(supi, ctx);
        }
        self.deliver_held(held, ctx);
        self.clean_up_if_unknown(supi, ctx);
    }
}

/// The answer to a request that makes no sense, if it has one that says so.
fn failure_of(message: &ngap::Message) -> Option<ngap::Message> {
    let (cause, diagnostics) = (Some(WRONG_STATE), None);
    let failure = match message {
        ngap::Message::InitialContextSetupRequest(request) => InitialContextSetupFailure {
            amf_ue_id: request.amf_ue_id,
            ran_ue_id: request.ran_ue_id,
            cause,
            diagnostics,
        }
        .into(),
        ngap::Message::UeContextModificationRequest(request) => UeContextModificationFailure {
            amf_ue_id: request.amf_ue_id,
            ran_ue_id: request.ran_ue_id,
            cause,
            diagnostics,
        }
        .into(),
        ngap::Message::HandoverRequest(request) => HandoverFailure {
            amf_ue_id: request.amf_ue_id,
            cause,
            diagnostics,
        }
        .into(),
        _ => return None,
    };
    Some(failure)
}

/// Answers a message that makes no sense: one that only an AMF sends, or that the gNB sends
/// before it has set up. Wrong answers get no answer (§10.4).
fn refuse(gnb: NodeId, message: &ngap::Message, ctx: &mut Ctx<'_, Amf>) {
    if let Some(failure) = failure_of(message) {
        send_ngap(gnb, &failure, ctx);
        return;
    }
    let (procedure_code, amf_ue_id, ran_ue_id) = match message {
        ngap::Message::NgReset(_) => (NgReset::PROCEDURE_CODE, None, None),
        ngap::Message::OverloadStart(_) => (OverloadStart::PROCEDURE_CODE, None, None),
        ngap::Message::OverloadStop(_) => (OverloadStop::PROCEDURE_CODE, None, None),
        ngap::Message::InitialUeMessage(message) => (
            InitialUeMessage::PROCEDURE_CODE,
            None,
            Some(message.ran_ue_id),
        ),
        ngap::Message::PathSwitchRequest(request) => (
            PathSwitchRequest::PROCEDURE_CODE,
            Some(request.amf_ue_id),
            Some(request.ran_ue_id),
        ),
        ngap::Message::PduSessionResourceModifyIndication(request) => (
            PduSessionResourceModifyIndication::PROCEDURE_CODE,
            Some(request.amf_ue_id),
            Some(request.ran_ue_id),
        ),
        ngap::Message::DownlinkNasTransport(message) => (
            DownlinkNasTransport::PROCEDURE_CODE,
            Some(message.amf_ue_id),
            Some(message.ran_ue_id),
        ),
        ngap::Message::DownlinkRanStatusTransfer(message) => (
            DownlinkRanStatusTransfer::PROCEDURE_CODE,
            Some(message.amf_ue_id),
            Some(message.ran_ue_id),
        ),
        ngap::Message::UeContextReleaseCommand(command) => {
            let (amf, ran) = match command.ue_ids {
                UeNgapIds::Pair { amf, ran } => (amf, Some(ran)),
                UeNgapIds::Amf(amf) => (amf, None),
            };
            (UeContextReleaseCommand::PROCEDURE_CODE, Some(amf), ran)
        }
        ngap::Message::PduSessionResourceSetupRequest(request) => (
            PduSessionResourceSetupRequest::PROCEDURE_CODE,
            Some(request.amf_ue_id),
            Some(request.ran_ue_id),
        ),
        ngap::Message::PduSessionResourceModifyRequest(request) => (
            PduSessionResourceModifyRequest::PROCEDURE_CODE,
            Some(request.amf_ue_id),
            Some(request.ran_ue_id),
        ),
        ngap::Message::PduSessionResourceReleaseCommand(command) => (
            PduSessionResourceReleaseCommand::PROCEDURE_CODE,
            Some(command.amf_ue_id),
            Some(command.ran_ue_id),
        ),
        // Answers to nothing that the AMF asked. The compiler cannot tell if a request is
        // missing above, because other crates may not list all messages.
        _ => return,
    };
    let error = ErrorIndication {
        amf_ue_id,
        ran_ue_id,
        cause: Some(WRONG_STATE),
        diagnostics: Some(CriticalityDiagnostics {
            procedure_code: Some(procedure_code),
            triggering_message: Some(TriggeringMessage::Initiating),
            ..CriticalityDiagnostics::default()
        }),
        s_tmsi: None,
    };
    send_ngap(gnb, &error.into(), ctx);
}

/// What was ignored, as an answer says it. The answer already says which procedure it is about
/// (§9.3.1.3).
fn in_answer(ignored: Option<CriticalityDiagnostics>) -> Option<CriticalityDiagnostics> {
    ignored.map(|ignored| CriticalityDiagnostics {
        elements: ignored.elements,
        ..CriticalityDiagnostics::default()
    })
}

/// Tells the gNB about elements that were ignored, if it wants to know. These messages
/// have no answer that could say so (§10.3.4.2).
pub(crate) fn report_ignored(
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

pub(crate) fn send_error(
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
