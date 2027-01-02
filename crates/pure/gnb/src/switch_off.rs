//! How a gNB prepares to be switched off by its operator.
//!
//! TS 38.300 §15.4.2.1 leaves the way open. This gNB asks the AMF to let every phone go (TS 38.413
//! §8.3.2), so that each one hears that its connection ends. It takes no new ones meanwhile, and says that
//! there is no room, so that a phone does not count this as a failure (TS 38.331 §5.3.15). A phone that rests
//! hears only calls, so it is called first (TS 38.300 §9.2.2.4.2). The gNB does not hand
//! phones over first, and does not tell other gNBs, although it may do the one and should do the other.

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::ngap::{Cause, CauseMisc, RanUeNgapId};
use rusty_core_node::TimerId;
use serde::{Deserialize, Serialize};

use crate::{Ctx, Event, Gnb, ReleaseReason, Setup, Timer};

/// How long the AMF and other gNBs may take. Our choice, as for a phone that is gone.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long the gNB stays on after that, so that phones get what it sent last. Our choice.
const LAST_WORDS: Duration = Duration::from_millis(100);

/// How far the gNB is.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) enum Goodbye {
    /// Some phones are still there. The timer says when the gNB stops waiting.
    LettingGo(TimerId),
    /// None is there any more, but may still get something.
    LastWords,
    /// There is nothing left to do.
    Ready,
}

impl Gnb {
    /// Whether phones can come here.
    pub(crate) fn takes_phones(&self) -> bool {
        self.setup == Setup::Complete && self.goodbye.is_none()
    }

    pub(crate) fn switch_off(&mut self, ctx: &mut Ctx<'_>) {
        if self.goodbye.is_some() {
            return;
        }
        ctx.emit(|| Event::SwitchingOff);
        if !self.has_phones() {
            self.be_ready(ctx);
            return;
        }
        self.goodbye = Some(Goodbye::LettingGo(
            ctx.set_timer(PATIENCE, Timer::SwitchOff),
        ));
        self.leave_guests(ctx);
        for id in self.connections.all() {
            let connection = self.connections.of_ran_id(id);
            let Some(connection) = connection.filter(|connection| connection.phone.is_some())
            else {
                // The gNB has asked already, or the phone is on its way here and is let go when it arrives.
                continue;
            };
            if connection.amf_id.is_none() {
                // The gNB cannot name it to the AMF yet.
                self.release(id, ReleaseReason::SwitchedOff, ctx);
            } else if !self.handovers.is_from_xn(id) {
                self.let_go_if_leaving(id, ctx);
            }
        }
    }

    /// Lets a phone go if the gNB is to be switched off, also one that has just arrived. One that came over Xn has
    /// to wait until the AMF knows that it is here.
    pub(crate) fn let_go_if_leaving(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        if self.goodbye.is_some() && !self.wakes_to_let_go(id, ctx) {
            self.say_goodbye(id, ctx);
        }
    }

    /// Asks the AMF to let a phone go that hears this gNB.
    pub(crate) fn say_goodbye(&self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let connection = self.connections.of_ran_id(id);
        if let Some(amf_ue_id) = connection.and_then(|connection| connection.amf_id) {
            let sessions: Vec<_> = self.sessions.of(id).map(|(id, _)| id).collect();
            let cause = Cause::Misc(CauseMisc::OmIntervention);
            self.request_release(amf_ue_id, id, &sessions, cause, ctx);
        }
    }

    fn has_phones(&self) -> bool {
        self.connections.len() > 0 || !self.has_left_guests()
    }

    /// Goes on once the last phone is gone.
    pub(crate) fn check_goodbye(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(Goodbye::LettingGo(timer)) = self.goodbye
            && !self.has_phones()
        {
            ctx.cancel_timer(timer);
            self.say_last_words(ctx);
        }
    }

    /// The timer expired.
    pub(crate) fn patience_ends(&mut self, ctx: &mut Ctx<'_>) {
        match self.goodbye {
            Some(Goodbye::LettingGo(_)) => {
                self.release_all(ReleaseReason::SwitchedOff, ctx);
                self.say_last_words(ctx);
            }
            Some(Goodbye::LastWords) => self.be_ready(ctx),
            Some(Goodbye::Ready) | None => {}
        }
    }

    fn say_last_words(&mut self, ctx: &mut Ctx<'_>) {
        ctx.set_timer(LAST_WORDS, Timer::SwitchOff);
        self.goodbye = Some(Goodbye::LastWords);
    }

    fn be_ready(&mut self, ctx: &mut Ctx<'_>) {
        self.goodbye = Some(Goodbye::Ready);
        ctx.emit(|| Event::ReadyToSwitchOff);
    }
}
