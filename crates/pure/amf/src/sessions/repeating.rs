//! Questions to SMFs, which the AMF repeats until it gets an answer.
//!
//! 3GPP leaves this to HTTP (TS 29.500 §5.2.8). A lost message would leave a session behind in the
//! SMF and the UPF, or its packets on the way to a gNB that the phone has left. The SMF recognizes a
//! repeated request by its number, and answers it as it did before.

use core::time::Duration;

use rusty_core_codec::{
    pfcp::delivery::BUSY_FOR,
    sbi::{
        RequestId, Response,
        nsmf::{self, UpdateError},
    },
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{PduSessionId, Supi};

use super::contexts::{Owner, Question, State, Topic};
use super::uplink::NOT_FORWARDED;
use crate::{Amf, Event, Message, Timer};

/// How long an SMF may take before it is asked again. Each pause after that is twice as long as the
/// one before. Our choice.
pub(crate) const FIRST_PAUSE: Duration = Duration::from_secs(2);
/// At this expiry the AMF gives up. The last copy comes after 14 seconds, while an SMF still knows the
/// request (`AnsweredRequests`).
const LAST_EXPIRY: u8 = 4;
/// How long the AMF waits after the last copy while a session waits for the answer, so 75 seconds in
/// all. Our choice: longer than our SMF waits for a busy UPF before it answers, so that it is not
/// taken for silent. A phone gives up after 80 seconds (TS 24.501 §6.4.1.6 a, T3580).
const LAST_PAUSE: Duration = Duration::from_secs(61);
const _: () = assert!(LAST_PAUSE.as_secs() > BUSY_FOR.as_secs());
/// The same for the end of a session, for which nobody waits. Our choice: the pauses go on to grow,
/// so that an SMF that is out of reach for up to four minutes still hears of it. An SMF that does
/// not know the request any more does not have the session either.
pub(crate) const LAST_EXPIRY_OF_RELEASE: u8 = 8;

impl Amf {
    /// Asks an SMF something, and waits for the answer.
    pub(super) fn ask_smf(
        &mut self,
        smf: NodeId,
        topic: Topic,
        ctx: &mut Ctx<'_, Self>,
        message: impl FnOnce(RequestId) -> nsmf::Message,
    ) -> RequestId {
        let id = self.phones.new_question();
        let message = message(id);
        ctx.send(smf, Message::Nsmf(message.clone()));
        let question = Question {
            smf,
            topic,
            message,
            timer: ctx.set_timer(FIRST_PAUSE, Timer::Smf(id)),
            expiries: 0,
            is_outdated: false,
        };
        self.sessions.asked(id, question);
        id
    }

    /// An SMF answers a question. Returns what it was about, if the AMF still waits for it.
    pub(super) fn answered_by_smf(
        &mut self,
        smf: NodeId,
        id: RequestId,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<Topic> {
        let question = self.sessions.answered(smf, id)?;
        ctx.cancel_timer(question.timer);
        Some(question.topic)
    }

    /// The question or the answer may be lost.
    ///
    /// If the SMF stays silent, the AMF does not know what it did, so the session ends on both sides.
    /// The SMF learns it if it comes back, and the phone when it wants to use the session. If the SMF has
    /// answered something later about the session, it knows it, so that the session stays.
    pub(crate) fn smf_is_silent(&mut self, id: RequestId, ctx: &mut Ctx<'_, Self>) {
        let Some(question) = self.sessions.question(id) else {
            return;
        };
        question.expiries += 1;
        let (last_expiry, last_pause) = match question.topic {
            Topic::Creation(..) | Topic::Update(..) => (LAST_EXPIRY, Some(LAST_PAUSE)),
            Topic::Release => (LAST_EXPIRY_OF_RELEASE, None),
        };
        if question.expiries < last_expiry {
            let is_last = question.expiries + 1 == last_expiry;
            let growing = FIRST_PAUSE * (1 << question.expiries);
            let pause = last_pause.filter(|_| is_last).unwrap_or(growing);
            question.timer = ctx.set_timer(pause, Timer::Smf(id));
            let message = question.message.clone();
            ctx.send(question.smf, Message::Nsmf(message));
            return self.sessions.was_repeated(id);
        }
        let Question {
            smf,
            topic,
            message,
            is_outdated,
            ..
        } = question.clone();
        match topic {
            Topic::Creation(supi, session) => {
                self.sessions.answered(smf, id);
                self.sessions.gone.remove(&id);
                let route = self.sessions.route(supi, session);
                // Otherwise the phone does not want it any more.
                if route.is_some_and(|route| route.state == State::Asked(id)) {
                    self.sessions.remove(supi, session);
                    ctx.emit(|| Event::SmfSilent { supi, session });
                    self.return_message(supi, session, message, ctx);
                }
            }
            Topic::Update(supi, session, context) => {
                let owner = Owner { smf, context };
                if !is_outdated && self.sessions.is_current(supi, session, owner) {
                    ctx.emit(|| Event::SmfSilent { supi, session });
                    self.return_message(supi, session, message, ctx);
                    self.release_context(owner, ctx);
                }
                // As if the SMF had said that it does not have the session, or that this came too late.
                let error = if is_outdated {
                    nsmf::Error::TimedOutRequest
                } else {
                    nsmf::Error::ContextNotFound
                };
                let result = Err(UpdateError {
                    error,
                    nas: None,
                    gnb: None,
                    recovery_time: self.recovery_time,
                });
                self.update_answered(smf, Response::to(id, result), ctx);
            }
            // There is nothing left that the AMF could do.
            Topic::Release => {
                self.sessions.answered(smf, id);
            }
        }
    }

    /// Gives a phone its message back, if the question had one (TS 24.501 §5.4.5.3.1 e).
    fn return_message(
        &mut self,
        supi: Supi,
        session: PduSessionId,
        question: nsmf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let nas = match question {
            nsmf::Message::CreateSmContext(request) => Some(request.operation.nas),
            nsmf::Message::UpdateSmContext(request) => request.operation.nas,
            _ => None,
        };
        if let (Some(nas), Some(id)) = (nas, self.phones.id_of(supi)) {
            self.send_back(id, supi, session, nas, NOT_FORWARDED, ctx);
        }
    }
}
