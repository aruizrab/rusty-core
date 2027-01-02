//! What the gNB does with the messages of the AMF (TS 38.413 §8).

use core::time::Duration;

use rusty_core_codec::ngap::{
    AmfUeNgapId, Cause, CauseProtocol, CauseRadioNetwork, ChainingCount, CriticalityDiagnostics,
    DecodeError, DownlinkNasTransport, ErrorIndication, HandoverCancel, HandoverNotify,
    HandoverPreparationFailure, InitialContextSetupFailure, InitialContextSetupRequest,
    InitialContextSetupResponse, InitialUeMessage, Message as Ngap, NgReset, NgSetupFailure,
    NgSetupResponse, OverloadStart, OverloadStop, Paging, PduSessionResourceModifyIndication,
    RanUeNgapId, Received, TimeToWait, TriggeringMessage, UeContextReleaseCommand,
    UeContextReleaseComplete, UeContextReleaseRequest, UeNgapIds, UplinkNasTransport,
    UplinkRanStatusTransfer,
};
use rusty_core_crypto::key::KGnb;

use crate::{
    Ctx, Downlink, Event, Gnb, HandoverCause, Message, ReleaseReason, Setup,
    connections::Connection, context::Context, release::listed,
};

/// The numbers of a phone, as far as a message has them.
type UeIds = (Option<AmfUeNgapId>, Option<RanUeNgapId>);

pub(crate) const WRONG_STATE: Cause =
    Cause::Protocol(CauseProtocol::MessageNotCompatibleWithReceiverState);

impl Gnb {
    pub(crate) fn handle_n2(&mut self, octets: &[u8], ctx: &mut Ctx<'_>) {
        let Received { message, ignored } = match Ngap::decode(octets) {
            Ok(received) => received,
            Err(error) => return self.not_decoded(error, ctx),
        };
        if self.keeps_for_resting(&message, octets, ctx) {
            return;
        }
        match message {
            Ngap::NgSetupResponse(response) if self.setup == Setup::Requested => {
                self.accepted(response, ctx);
                self.report_ignored((None, None), ignored, ctx);
            }
            Ngap::NgSetupFailure(failure) if self.setup == Setup::Requested => {
                self.refused(&failure, ctx);
                self.report_ignored((None, None), ignored, ctx);
            }
            Ngap::DownlinkNasTransport(message) => {
                self.downlink_nas(message, ignored, ctx);
            }
            Ngap::InitialContextSetupRequest(request) => {
                self.set_up_context(request, ignored, ctx);
            }
            Ngap::UeContextModificationRequest(request) => {
                self.modify_context(&request, ignored, ctx);
            }
            Ngap::UeContextReleaseCommand(command) => {
                self.release_by_command(&command, ignored, ctx);
            }
            Ngap::PduSessionResourceSetupRequest(request) => {
                self.set_up_sessions(request, ignored, ctx);
            }
            Ngap::PduSessionResourceModifyRequest(request) => {
                self.modify_sessions(request, ignored, ctx);
            }
            Ngap::PduSessionResourceReleaseCommand(command) => {
                self.release_sessions(command, ignored, ctx);
            }
            Ngap::PduSessionResourceModifyConfirm(answer) => {
                let ids = (Some(answer.amf_ue_id), Some(answer.ran_ue_id));
                self.core_answers(&answer, ctx);
                self.report_ignored(ids, ignored, ctx);
            }
            Ngap::HandoverCommand(command) => {
                let ids = (Some(command.amf_ue_id), Some(command.ran_ue_id));
                self.handover_commanded(&command, ctx);
                self.report_ignored(ids, ignored, ctx);
            }
            Ngap::HandoverPreparationFailure(failure) => {
                let ids = (Some(failure.amf_ue_id), Some(failure.ran_ue_id));
                self.handover_refused(&failure, ctx);
                self.report_ignored(ids, ignored, ctx);
            }
            Ngap::PathSwitchRequestAcknowledge(answer) => {
                let ids = (Some(answer.amf_ue_id), Some(answer.ran_ue_id));
                self.path_switched(&answer, ctx);
                self.report_ignored(ids, ignored, ctx);
            }
            Ngap::PathSwitchRequestFailure(failure) => {
                let ids = (Some(failure.amf_ue_id), Some(failure.ran_ue_id));
                self.path_not_switched(&failure, ctx);
                self.report_ignored(ids, ignored, ctx);
            }
            // The gNB does not number packets, so it has no use for the status (TS 38.413 §8.4.7).
            Ngap::DownlinkRanStatusTransfer(status) => {
                let ids = (Some(status.amf_ue_id), Some(status.ran_ue_id));
                let known = self.identify(status.amf_ue_id, status.ran_ue_id, ctx);
                if known.is_some() {
                    self.report_ignored(ids, ignored, ctx);
                }
            }
            Ngap::HandoverRequest(request) => self.expect_phone(&request, ignored, ctx),
            Ngap::HandoverCancelAcknowledge(answer) => {
                let ids = (Some(answer.amf_ue_id), Some(answer.ran_ue_id));
                self.cancel_acknowledged(&answer, ctx);
                self.report_ignored(ids, ignored, ctx);
            }
            Ngap::Paging(page) if self.setup == Setup::Complete => {
                self.page(&page, ctx);
                self.report_ignored((None, None), ignored, ctx);
            }
            Ngap::NgReset(reset) if self.setup == Setup::Complete => {
                self.reset(reset, ignored, ctx);
            }
            Ngap::OverloadStart(message) if self.setup == Setup::Complete => {
                self.amf_overloaded(Some(&message), ignored, ctx);
            }
            Ngap::OverloadStop(_) if self.setup == Setup::Complete => {
                self.amf_overloaded(None, ignored, ctx);
            }
            Ngap::ErrorIndication(error) => self.error_reported(&error, ctx),

            message => self.refuse_request(message, ctx),
        }
    }

    fn not_decoded(&mut self, error: DecodeError, ctx: &mut Ctx<'_>) {
        let answer = error.answer();
        let refusal = match &answer {
            Some(Ngap::HandoverFailure(failure)) => failure.cause,
            _ => None,
        };
        if let Some(answer) = answer {
            self.send_n2(answer, ctx);
        }
        ctx.emit(|| Event::Undecodable(error));
        if let Some(cause) = refusal {
            let cause = HandoverCause::N2(cause);
            ctx.emit(|| Event::PhoneNotTaken { cause });
        }
    }

    /// Refuses requests that only a gNB sends, or that come before the setup (TS 38.413 §10.4).
    fn refuse_request(&self, message: Ngap, ctx: &mut Ctx<'_>) {
        match message {
            Ngap::Paging(_) => self.refuse(Paging::PROCEDURE_CODE, (None, None), ctx),
            Ngap::NgReset(_) => self.refuse(NgReset::PROCEDURE_CODE, (None, None), ctx),
            Ngap::OverloadStart(_) => self.refuse(OverloadStart::PROCEDURE_CODE, (None, None), ctx),
            Ngap::OverloadStop(_) => self.refuse(OverloadStop::PROCEDURE_CODE, (None, None), ctx),
            Ngap::NgSetupRequest(_) => {
                let failure = NgSetupFailure {
                    cause: Some(WRONG_STATE),
                    time_to_wait: None,
                    diagnostics: None,
                };
                self.send_n2(failure, ctx);
                self.unexpected(ctx);
            }
            Ngap::HandoverRequired(message) => {
                let failure = HandoverPreparationFailure {
                    amf_ue_id: message.amf_ue_id,
                    ran_ue_id: message.ran_ue_id,
                    cause: Some(WRONG_STATE),
                    diagnostics: None,
                };
                self.send_n2(failure, ctx);
                self.unexpected(ctx);
            }
            Ngap::HandoverNotify(message) => {
                let ids = (Some(message.amf_ue_id), Some(message.ran_ue_id));
                self.refuse(HandoverNotify::PROCEDURE_CODE, ids, ctx);
            }
            Ngap::UplinkRanStatusTransfer(message) => {
                let ids = (Some(message.amf_ue_id), Some(message.ran_ue_id));
                self.refuse(UplinkRanStatusTransfer::PROCEDURE_CODE, ids, ctx);
            }
            Ngap::HandoverCancel(message) => {
                let ids = (Some(message.amf_ue_id), Some(message.ran_ue_id));
                self.refuse(HandoverCancel::PROCEDURE_CODE, ids, ctx);
            }
            Ngap::PduSessionResourceModifyIndication(message) => {
                let ids = (Some(message.amf_ue_id), Some(message.ran_ue_id));
                self.refuse(PduSessionResourceModifyIndication::PROCEDURE_CODE, ids, ctx);
            }
            Ngap::InitialUeMessage(message) => {
                let ids = (None, Some(message.ran_ue_id));
                self.refuse(InitialUeMessage::PROCEDURE_CODE, ids, ctx);
            }
            Ngap::UplinkNasTransport(message) => {
                let ids = (Some(message.amf_ue_id), Some(message.ran_ue_id));
                self.refuse(UplinkNasTransport::PROCEDURE_CODE, ids, ctx);
            }
            Ngap::UeContextReleaseRequest(message) => {
                let ids = (Some(message.amf_ue_id), Some(message.ran_ue_id));
                self.refuse(UeContextReleaseRequest::PROCEDURE_CODE, ids, ctx);
            }

            // Answers to nothing that the gNB asked. They get no answer (§10.4).
            _ => self.unexpected(ctx),
        }
    }

    pub(crate) fn unexpected(&self, ctx: &mut Ctx<'_>) {
        let from = self.config.amf;
        ctx.emit(|| Event::Unexpected { from });
    }

    /// Refuses a message that starts a procedure without an answer (§10.4).
    fn refuse(&self, procedure_code: u8, ids: UeIds, ctx: &mut Ctx<'_>) {
        let diagnostics = CriticalityDiagnostics {
            procedure_code: Some(procedure_code),
            triggering_message: Some(TriggeringMessage::Initiating),
            ..CriticalityDiagnostics::default()
        };
        self.send_error(ids, WRONG_STATE, Some(diagnostics), ctx);
        self.unexpected(ctx);
    }

    /// Tells the AMF about elements that were ignored, if it wants to know and the
    /// message has no answer that could say so (§10.3.4.2).
    pub(crate) fn report_ignored(
        &self,
        ids: UeIds,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        if ignored.is_some() {
            let cause = Cause::Protocol(CauseProtocol::AbstractSyntaxErrorIgnoreAndNotify);
            self.send_error(ids, cause, ignored, ctx);
        }
    }

    fn send_error(
        &self,
        (amf_ue_id, ran_ue_id): UeIds,
        cause: Cause,
        diagnostics: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let error = ErrorIndication {
            amf_ue_id,
            ran_ue_id,
            cause: Some(cause),
            diagnostics,
            s_tmsi: None,
        };
        self.send_n2(error, ctx);
    }

    fn accepted(&mut self, response: NgSetupResponse, ctx: &mut Ctx<'_>) {
        self.setup = Setup::Complete;
        // An AMF that still has too much to do says so again.
        self.overload = None;
        self.stop_setup_timer(ctx);
        self.links.belongs_to(&response.served_guamis);
        ctx.emit(|| Event::SetupComplete { amf: response.name });
        self.set_up_xn(ctx);
    }

    /// Tries again only if the AMF says when (§8.7.1.3). Otherwise the
    /// configuration does not fit, and asking again would not change that.
    fn refused(&mut self, failure: &NgSetupFailure, ctx: &mut Ctx<'_>) {
        self.setup = Setup::Down;
        self.stop_setup_timer(ctx);
        let retry_after = failure.time_to_wait.and_then(duration);
        if let Some(delay) = retry_after {
            self.retry_setup_after(delay, ctx);
        }
        ctx.emit(|| Event::SetupRefused {
            cause: failure.cause,
            retry_after,
        });
    }

    fn downlink_nas(
        &mut self,
        message: DownlinkNasTransport,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let (amf_id, ran_id) = (message.amf_ue_id, message.ran_ue_id);
        let Some(connection) = self.identify(amf_id, ran_id, ctx) else {
            return;
        };
        self.send_nas(connection, message.nas, ctx);
        self.report_ignored((Some(amf_id), Some(ran_id)), ignored, ctx);
    }

    /// The radio is not encrypted, so the gNB only keeps the key for other gNBs.
    fn set_up_context(
        &mut self,
        request: InitialContextSetupRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let (amf_ue_id, ran_ue_id) = (request.amf_ue_id, request.ran_ue_id);
        let Some(Connection { phone, .. }) = self.identify(amf_ue_id, ran_ue_id, ctx) else {
            return;
        };
        let Some(phone) = phone else {
            // §8.3.1.3.
            let cause = CauseRadioNetwork::RadioConnectionWithUeLost;
            let failure = InitialContextSetupFailure {
                amf_ue_id,
                ran_ue_id,
                cause: Some(Cause::RadioNetwork(cause)),
                diagnostics: ignored,
            };
            self.send_n2(failure, ctx);
            return;
        };
        self.note_assistance(ran_ue_id, request.assistance.as_ref(), request.reports);
        if self.config.has_xn() {
            let context = Context::new(
                request.guami,
                request.security_capabilities,
                KGnb::from_bytes(*request.key.as_bytes()),
                ChainingCount::default(),
            );
            self.handovers.contexts.insert(ran_ue_id, context);
        }
        (self.connections.in_slices).set(ran_ue_id, request.slice_rates.as_ref());
        if let Some(nas) = request.nas {
            ctx.send(phone, Message::Downlink(Downlink::Nas(nas)));
        }
        let response = InitialContextSetupResponse {
            amf_ue_id,
            ran_ue_id,
            diagnostics: ignored,
        };
        self.send_n2(response, ctx);
        ctx.emit(|| Event::PhoneContextSetUp { phone });
    }

    fn release_by_command(
        &mut self,
        command: &UeContextReleaseCommand,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let (amf_ue_id, connection) = match command.ue_ids {
            UeNgapIds::Pair { amf, ran } => (amf, self.identify(amf, ran, ctx)),
            UeNgapIds::Amf(amf) => {
                let connection = self.connections.of_amf_id(amf);
                if connection.is_none() {
                    let cause = CauseRadioNetwork::InconsistentRemoteUeNgapId;
                    self.wrong_phone((Some(amf), None), cause, ctx);
                }
                (amf, connection)
            }
        };
        let Some(Connection { ran_id, .. }) = connection else {
            return;
        };
        let sessions = self.release(ran_id, ReleaseReason::Command(command.cause), ctx);
        let complete = UeContextReleaseComplete {
            amf_ue_id,
            ran_ue_id: ran_id,
            location: Some(self.config.location()),
            sessions: listed(&sessions),
            diagnostics: ignored,
        };
        self.send_n2(complete, ctx);
    }

    /// If the numbers of a phone were wrong, both sides forget it (§10.6).
    fn error_reported(&mut self, error: &ErrorIndication, ctx: &mut Ctx<'_>) {
        ctx.emit(|| Event::ReportedByAmf(error.cause));
        let wrong_numbers = matches!(
            error.cause,
            Some(Cause::RadioNetwork(
                CauseRadioNetwork::UnknownLocalUeNgapId
                    | CauseRadioNetwork::InconsistentRemoteUeNgapId
            ))
        );
        if !wrong_numbers {
            self.first_message_failed(error, ctx);
            return;
        }
        // The AMF has the phone at its new gNB already. That one ends what is left here, once it has
        // the packets that still come.
        if error
            .ran_ue_id
            .is_some_and(|id| self.handovers.has_left(id))
        {
            return;
        }
        self.release_named(
            (error.amf_ue_id, error.ran_ue_id),
            ReleaseReason::Mismatch,
            ctx,
        );
    }

    /// Lets a phone go if the AMF reports a fault in its first message. The AMF does not
    /// know it then, and will never answer. An error that names no number of the AMF, about
    /// a phone for which the gNB has none either, can only be about that message.
    fn first_message_failed(&mut self, error: &ErrorIndication, ctx: &mut Ctx<'_>) {
        let went_on = Cause::Protocol(CauseProtocol::AbstractSyntaxErrorIgnoreAndNotify);
        if error.cause == Some(went_on) || error.amf_ue_id.is_some() {
            return;
        }
        let connection = error
            .ran_ue_id
            .and_then(|id| self.connections.of_ran_id(id));
        if let Some(connection) = connection.filter(|connection| connection.amf_id.is_none()) {
            self.release(connection.ran_id, ReleaseReason::NotAccepted, ctx);
        }
    }

    /// Finds the phone that a message is about. If there is none, reports that and
    /// the message has to be dropped.
    pub(crate) fn identify(
        &mut self,
        amf_id: AmfUeNgapId,
        ran_id: RanUeNgapId,
        ctx: &mut Ctx<'_>,
    ) -> Option<Connection> {
        let connection = self.find_named(amf_id, ran_id, ctx)?;
        if connection.phone.is_some() {
            self.use_connection(ran_id, ctx);
        }
        Some(connection)
    }

    /// The same for a message that says nothing to the phone and nothing about what it does, so that a
    /// quiet phone stays quiet.
    pub(crate) fn find_named(
        &mut self,
        amf_id: AmfUeNgapId,
        ran_id: RanUeNgapId,
        ctx: &mut Ctx<'_>,
    ) -> Option<Connection> {
        match self.connections.identify(amf_id, ran_id) {
            Ok(connection) => Some(connection),
            Err(cause) => {
                self.wrong_phone((Some(amf_id), Some(ran_id)), cause, ctx);
                None
            }
        }
    }

    /// Reports numbers that do not fit, and ends the connections that have one of them.
    ///
    /// §10.6 asks for both only in the first answer of the AMF about a phone, and later for
    /// those with the wrong number. But the AMF cannot see in the report which one that was.
    /// Ending both keeps the two sides in agreement.
    fn wrong_phone(&mut self, ids: UeIds, cause: CauseRadioNetwork, ctx: &mut Ctx<'_>) {
        let cause = Cause::RadioNetwork(cause);
        self.send_error(ids, cause, None, ctx);
        ctx.emit(|| Event::WrongPhone(cause));
        self.release_named(ids, ReleaseReason::Mismatch, ctx);
    }

    /// Ends the connections that have one of these numbers. If the numbers do not belong
    /// together, that can be two.
    pub(crate) fn release_named(
        &mut self,
        (amf_id, ran_id): UeIds,
        reason: ReleaseReason,
        ctx: &mut Ctx<'_>,
    ) {
        if let Some(id) = ran_id {
            self.release(id, reason, ctx);
        }
        if let Some(connection) = amf_id.and_then(|id| self.connections.of_amf_id(id)) {
            self.release(connection.ran_id, reason, ctx);
        }
    }
}

/// `None` for a value of a later release, which the codec does not produce.
pub(crate) fn duration(time: TimeToWait) -> Option<Duration> {
    let seconds = match time {
        TimeToWait::Seconds1 => 1,
        TimeToWait::Seconds2 => 2,
        TimeToWait::Seconds5 => 5,
        TimeToWait::Seconds10 => 10,
        TimeToWait::Seconds20 => 20,
        TimeToWait::Seconds60 => 60,
        _ => return None,
    };
    Some(Duration::from_secs(seconds))
}
