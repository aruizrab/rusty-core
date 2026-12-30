//! Brings the user planes back that a phone asks for (TS 23.502 §4.2.3.2).

use alloc::{boxed::Box, collections::BTreeSet, vec::Vec};

use rusty_core_codec::{
    nas::ServiceAccept,
    ngap::AmfUeNgapId,
    sbi::{RequestId, nsmf::UserPlaneState},
};
use rusty_core_node::{Ctx, Time};
use rusty_core_types::{PduSessionId, Snssai, Supi};
use serde::{Deserialize, Serialize};

use crate::{Amf, Event};

/// What a service request says about the sessions of the phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Wish {
    /// Whether it says which sessions the phone has. Then the answer says it too.
    pub says_sessions: bool,
    /// The sessions in which the phone wants to send something.
    pub uplink_data: Option<BTreeSet<PduSessionId>>,
}

/// User planes that a phone waits for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Activation {
    /// What the phone asked for. `None` if it did not ask, but only answered a call with an
    /// update of its registration, or began one since. Then it gets no answer.
    wish: Option<Wish>,
    /// The questions that no SMF has answered yet.
    questions: Vec<Asked>,
}

/// A question to an SMF for the user plane of a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Asked {
    question: RequestId,
    session: PduSessionId,
    /// Whether the gNB has said since how an earlier setup of the session went. Then nothing was
    /// lost, and to set it up again would take away the tunnel that the SMF hears of now.
    is_settled: bool,
}

impl Activation {
    /// The sessions whose SMF has not answered.
    pub(super) fn waiting(&self) -> impl Iterator<Item = PduSessionId> {
        self.questions.iter().map(|asked| asked.session)
    }
}

impl Amf {
    /// Whether the phone may use a slice where it is. While it comes back with a service request,
    /// this knows only the slices that are away (issue #605).
    fn may_use(&mut self, id: AmfUeNgapId, slice: Snssai) -> bool {
        let registration = self.phones.registration_at(id);
        registration.is_none_or(|it| it.allowed_slices.contains(&slice))
            && !self.is_slice_away(id, slice)
    }

    /// Asks the SMFs for the user planes that the phone wants, and for those that the gNB does not
    /// have of the sessions for which the phone was `called` (steps 4 and 11). A phone that has a
    /// user plane does not ask for it, so if the gNB should have it, a message was lost, unless the
    /// gNB still works on it.
    ///
    /// Each one goes to the gNB as soon as its SMF has answered, but the phone gets its answer after
    /// all SMFs (step 12). Returns the answer if there is nothing to wait for, and the phone has a `wish`.
    pub(crate) fn activate_sessions(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        wish: Option<Wish>,
        called: &[PduSessionId],
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<ServiceAccept> {
        // A phone that repeats its request still waits for the same.
        let earlier = self.phones.activation(id).and_then(Option::take);
        let (earlier_wish, mut questions) =
            earlier.map_or_else(Default::default, |it| (it.wish, it.questions));
        let wish = wish.or(earlier_wish);
        let wanted = wish.as_ref().and_then(|wish| wish.uplink_data.as_ref());
        let wanted = wanted.into_iter().flatten().map(|session| (session, true));
        let called = called.iter().map(|session| (session, false));
        // Where the phone may not be served, it gets none (step 3).
        let is_barred = self.is_barred(supi);
        for (&session, is_wanted) in wanted.chain(called).filter(|_| !is_barred) {
            let route = self.sessions.route(supi, session);
            if route.is_some_and(|route| !self.may_use(id, route.slice)) {
                // It ends already, or once the phone knows that.
                continue;
            }
            let is_asked = questions.iter().any(|asked| asked.session == session);
            let is_lost = is_wanted && !self.is_under_way(id, session, ctx.now());
            if !is_asked && (is_lost || self.is_missing(id, session)) {
                let to = UserPlaneState::Activating;
                let question = self.change_user_plane(supi, session, to, ctx);
                questions.extend(question.map(|question| Asked {
                    question,
                    session,
                    is_settled: false,
                }));
            }
        }
        if questions.is_empty() {
            return wish.map(|wish| self.service_accept(id, supi, &wish));
        }
        if let Some(activation) = self.phones.activation(id) {
            *activation = Some(Box::new(Activation { wish, questions }));
        }
        None
    }

    /// The phone updates its registration, so it does not wait for the answer to its service request
    /// any more (TS 24.501 §5.6.1.7, case d). Its user planes still come back.
    pub(crate) fn service_request_ended(&mut self, id: AmfUeNgapId) {
        if let Some(Some(activation)) = self.phones.activation(id) {
            activation.wish = None;
        }
    }

    /// Whether the gNB still needs to set a session up because of this question.
    pub(super) fn needs_set_up(&mut self, supi: Supi, question: RequestId) -> bool {
        let id = self.phones.id_of(supi);
        let activation = id.and_then(|id| self.phones.activation(id)?.as_ref());
        let asked =
            activation.and_then(|it| it.questions.iter().find(|it| it.question == question));
        asked.is_some_and(|asked| !asked.is_settled)
    }

    /// The gNB says how the setup of a session went, and its SMF gets to know.
    pub(super) fn set_up_settled(&mut self, id: AmfUeNgapId, session: PduSessionId) {
        if let Some(Some(activation)) = self.phones.activation(id) {
            for asked in &mut activation.questions {
                asked.is_settled |= asked.session == session;
            }
        }
    }

    /// An SMF has answered.
    pub(super) fn activation_answered(
        &mut self,
        supi: Supi,
        question: RequestId,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(id) = self.phones.id_of(supi) else {
            return;
        };
        if let Some(Some(activation)) = self.phones.activation(id) {
            activation
                .questions
                .retain(|asked| asked.question != question);
        }
        self.finish_activation(id, supi, ctx);
    }

    /// Once all SMFs have answered, the phone gets its answer. During a path switch, what they said
    /// for the gNB still waits, and the gNB has to know of it first.
    pub(crate) fn finish_activation(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if self.phones.path_switch(id).is_some() {
            return;
        }
        let Some(waiting) = self.phones.activation(id) else {
            return;
        };
        let Some(activation) = waiting.take_if(|activation| activation.questions.is_empty()) else {
            return;
        };
        // It can have begun to register from the start, or was told to leave.
        if !self.phones.is_served(id) {
            return;
        }
        if let Some(wish) = &activation.wish {
            let accept = self.service_accept(id, supi, wish);
            self.send(id, accept, ctx);
            ctx.emit(|| Event::ServiceAccepted(id));
            // They can have waited for the end of a handover, which the request ended.
            self.update_slices(id, ctx);
        }
        self.renew_keys_if_needed(id, ctx);
    }

    /// Whether the gNB does not have a session, and was not told to set it up.
    fn is_missing(&mut self, id: AmfUeNgapId, session: PduSessionId) -> bool {
        let radio = self.phones.radio(id);
        !radio.is_some_and(|radio| radio.is_set_up(session))
    }

    /// Whether the gNB was told to do something about a session, and can still answer.
    fn is_under_way(&mut self, id: AmfUeNgapId, session: PduSessionId, now: Time) -> bool {
        let radio = self.phones.radio(id);
        radio.is_some_and(|radio| radio.is_under_way(session, now))
    }

    /// Says which sessions there are, and which user planes did not come back (TS 24.501
    /// §5.6.1.4.1). A phone that wants to use one that is gone learns it, also if it did not say
    /// which it has.
    fn service_accept(&mut self, id: AmfUeNgapId, supi: Supi, wish: &Wish) -> ServiceAccept {
        let mut wanted = wish.uplink_data.iter().flatten();
        let wants_lost = wanted.any(|session| self.sessions.route(supi, *session).is_none());
        let says_sessions = wish.says_sessions || wants_lost;
        let sessions = says_sessions.then(|| self.sessions.of(supi));
        let not_reactivated = wish.uplink_data.as_ref().map(|wanted| {
            let wanted = wanted.iter().copied();
            wanted.filter(|it| self.is_missing(id, *it)).collect()
        });
        ServiceAccept {
            sessions: sessions.map(|sessions| sessions.into_iter().collect()),
            not_reactivated,
        }
    }
}
