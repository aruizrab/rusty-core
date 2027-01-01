//! How a phone leaves the network, because it wants to or has to (TS 24.501 §5.5.2,
//! TS 23.502 §4.2.2.3).

use rusty_core_codec::{
    nas::{
        AccessType, DeregistrationAccept, DeregistrationRequest, GmmCause, InitialMessage,
        NetworkDeregistrationRequest,
    },
    ngap::{AmfUeNgapId, Cause, CauseNas},
    sbi::{
        self,
        nudm::{self, DeregisterAmf},
    },
};
use rusty_core_node::Ctx;
use rusty_core_types::Supi;

use crate::{
    Amf, Departure, Event, Failure,
    phones::{Reach, Step},
};

/// What the gNB learns when it has to let go of a phone that left (TS 23.502 §4.2.2.3.2,
/// step 8).
const LEFT: Cause = Cause::Nas(CauseNas::Deregister);

impl Amf {
    /// Handles a connection that a phone makes only to leave.
    ///
    /// If the AMF cannot tell with its keys who that is, the phone stays registered,
    /// because the request may come from someone else. TS 24.501 §4.4.4.3 allows that if
    /// the AMF does not authenticate the phone. The phone still considers itself gone when
    /// its connection ends (§5.5.2.2.6 a).
    pub(crate) fn leave_from_idle(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        request: &DeregistrationRequest,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if leaves_this_access(request)
            && let Some((InitialMessage::Deregistration(request), _)) = self.recognize(
                id,
                octets,
                self.tmsi_in(&request.identity),
                request.key_set,
                ctx,
            )
        {
            return self.leave(id, &request, ctx);
        }
        ctx.emit(|| Event::UnexpectedNas(id));
        self.release(id, Cause::Nas(CauseNas::Unspecified), ctx);
    }

    /// Handles a phone that wants to leave on a connection that it uses already.
    ///
    /// Nothing else that is under way with the phone goes on (§5.4.2.7 c, §5.5.1.2.8 h,
    /// §5.5.2.3.5 c). TS 24.501 §5.4.3.6 f wants to know first who the phone
    /// is, but nobody whom the AMF does not know is registered.
    pub(crate) fn receive_deregistration(
        &mut self,
        id: AmfUeNgapId,
        step: Step,
        request: &DeregistrationRequest,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.phones.set_step(id, step);
        if leaves_this_access(request) {
            self.leave(id, request, ctx);
        } else {
            ctx.emit(|| Event::UnexpectedNas(id));
        }
    }

    /// Lets a phone go that wants to (§5.5.2.2.2). The keys stay, so that it can come back
    /// with them (TS 33.501 §6.8.1.1.1).
    fn leave(&mut self, id: AmfUeNgapId, request: &DeregistrationRequest, ctx: &mut Ctx<'_, Self>) {
        self.abort(id, Failure::Left, ctx);
        if let Some(supi) = self.phones.supi(id) {
            let departure = if request.switch_off {
                Departure::SwitchedOff
            } else {
                Departure::Wanted
            };
            self.end_registration(supi, departure, ctx);
        }
        // A phone that is switched off does not listen any more.
        if !request.switch_off {
            self.send(id, DeregistrationAccept, ctx);
        }
        self.release(id, LEFT, ctx);
    }

    /// Makes a phone leave (§5.5.2.3).
    pub(crate) fn remove(&mut self, supi: Supi, cause: GmmCause, ctx: &mut Ctx<'_, Self>) {
        match self.phones.reach(supi) {
            Reach::Unknown => ctx.emit(|| Event::NothingToDeregister(supi)),
            // Nothing can be said to the phone: it has no connection, or takes the old keys
            // for wrong already. It learns that it is gone when it speaks up again.
            Reach::Idle => self.end_registration(supi, Departure::Removed(cause), ctx),
            Reach::ChangingKeys(id) => {
                self.end_registration(supi, Departure::Removed(cause), ctx);
                self.release(id, LEFT, ctx);
            }
            // The answer to a phone that asks is that it may not.
            Reach::Registering(id) => {
                self.stop_challenge(id, ctx);
                self.end_registration(supi, Departure::Removed(cause), ctx);
                self.reject(id, cause, ctx);
            }
            // If the Registration Accept arrived, the phone leaves. Otherwise it ignores the
            // request (§5.5.1.2.7 g), which is sent again until the AMF gives up.
            Reach::Accepted(id) | Reach::HandingOver(id) | Reach::Registered(id) => {
                self.stop_challenge(id, ctx);
                self.end_registration(supi, Departure::Removed(cause), ctx);
                self.send_removal(id, cause, ctx);
                self.enter(id, Step::Removal(cause), ctx);
            }
        }
    }

    /// Tells a phone to leave. It should stay away, because the AMF removes a phone only
    /// when somebody wants that.
    pub(crate) fn send_removal(
        &mut self,
        id: AmfUeNgapId,
        cause: GmmCause,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let request = NetworkDeregistrationRequest {
            register_again: false,
            access: AccessType::ThreeGpp,
            cause: Some(cause),
            wait: None,
        };
        self.send(id, request, ctx);
    }

    /// Lets a phone go that was told to leave (§5.5.2.3.3). It has no keys any more
    /// (§5.5.2.3.2).
    pub(crate) fn removal_accepted(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        self.phones.forget_keys(id);
        self.release(id, LEFT, ctx);
    }

    /// The AUSF does not have to wait any more for the answer to a challenge.
    fn stop_challenge(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        match self.phones.take_step(id) {
            Some(Step::Answer { authentication, .. }) => {
                self.deny(id, &authentication, ctx);
            }
            Some(step) => self.phones.set_step(id, step),
            None => {}
        }
    }

    /// Ends the registration of a phone, if it has one, and all that belongs to it in
    /// other functions.
    pub(crate) fn end_registration(
        &mut self,
        supi: Supi,
        departure: Departure,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.silent.forget(supi, ctx);
        if self.phones.end_registration(supi) {
            ctx.emit(|| Event::Deregistered { supi, departure });
        }
        self.clean_up(supi, ctx);
    }

    /// Cleans up if a phone cannot come back to its registration.
    pub(crate) fn clean_up_if_unknown(&mut self, supi: Option<Supi>, ctx: &mut Ctx<'_, Self>) {
        if let Some(supi) = supi
            && self.phones.reach(supi) == Reach::Unknown
        {
            self.clean_up(supi, ctx);
        }
    }

    /// Ends the data sessions of a phone that is gone, and tells the UDM that this AMF does
    /// not serve it any more. Nothing depends on the answers.
    fn clean_up(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        self.end_sessions(supi, ctx);
        self.end_policy(supi, ctx);
        self.leave_slices(supi, &[], ctx);
        if self.known_to_udm.remove(&supi) {
            let operation = DeregisterAmf {
                supi,
                guami: self.config.guami,
                recovery_time: self.recovery_time,
            };
            let id = self.phones.new_question();
            let request = sbi::Request { id, operation };
            ctx.send(
                self.config.udm,
                nudm::Message::DeregisterAmf(request).into(),
            );
        }
    }
}

/// Whether the phone leaves the access that the AMF serves. The other one is not
/// implemented, so no phone is registered there.
pub(crate) fn leaves_this_access(request: &DeregistrationRequest) -> bool {
    matches!(request.access, AccessType::ThreeGpp | AccessType::Both)
}
