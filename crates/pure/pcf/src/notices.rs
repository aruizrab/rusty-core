//! What the PCF tells an SMF or an AMF that decided nothing itself. It repeats that until it is
//! answered. Otherwise a lost message would leave a session or phone with what counted before.

use alloc::collections::BTreeMap;
use core::time::Duration;

use rusty_core_codec::sbi::{
    Request, RequestId,
    npcf::{self, AmPolicyRef, Counting, SmPolicyRef, UpdateAmPolicy, UpdateNotify},
};
use rusty_core_node::{Ctx, NodeId, TimerId};
use rusty_core_types::Supi;
use serde::{Deserialize, Serialize};

use crate::{Event, Message, Pcf, Timer};

/// How long somebody may take before it is told again. Each pause after that is twice as long as the
/// one before. Our choice, as for the requests of our SMF.
const FIRST_PAUSE: Duration = Duration::from_secs(2);
/// At this expiry the PCF gives up. Somebody who is out of reach for up to four minutes still hears
/// of it.
const LAST_EXPIRY: u8 = 8;

/// Whom a notice is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum About {
    Session(SmPolicyRef),
    Phone(Supi),
}

/// A notice that has no answer yet. It does not hold what the notice says, because each copy says what
/// counts by then.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Notice {
    about: About,
    expiries: u8,
    timer: Option<TimerId>,
}

/// All that have no answer yet, by their numbers. There is at most one for each session and phone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Notices {
    waiting: BTreeMap<u64, Notice>,
    /// The number of the next one. A higher one is newer.
    next: u64,
}

impl Notices {
    fn add(&mut self, about: About) -> u64 {
        let id = self.next;
        self.next += 1;
        let notice = Notice {
            about,
            expiries: 0,
            timer: None,
        };
        self.waiting.insert(id, notice);
        id
    }

    /// Nobody has to hear of it any more.
    pub(crate) fn remove(&mut self, id: Option<u64>, ctx: &mut Ctx<'_, Pcf>) {
        let known = id.and_then(|id| self.waiting.remove(&id));
        if let Some(timer) = known.and_then(|known| known.timer) {
            ctx.cancel_timer(timer);
        }
    }

    /// The session that a notice is about.
    pub(crate) fn session(&self, RequestId(id): RequestId) -> Option<SmPolicyRef> {
        match self.waiting.get(&id)?.about {
            About::Session(policy) => Some(policy),
            About::Phone(_) => None,
        }
    }

    /// The phone that a notice is about.
    pub(crate) fn phone(&self, RequestId(id): RequestId) -> Option<Supi> {
        match self.waiting.get(&id)?.about {
            About::Phone(supi) => Some(supi),
            About::Session(_) => None,
        }
    }
}

impl Pcf {
    /// Tells the SMF what an open session may do now (TS 29.512 §4.2.3.2).
    pub(crate) fn tell_about_session(&mut self, policy: SmPolicyRef, ctx: &mut Ctx<'_, Self>) {
        let id = self.notices.add(About::Session(policy));
        if let Some(known) = self.association(policy) {
            let old = known.notice.replace(id);
            self.notices.remove(old, ctx);
        }
        self.send_notice(id, ctx);
    }

    /// Tells the AMF what a phone may do now (TS 29.507 §4.2.4.2).
    pub(crate) fn tell_about_phone(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        let id = self.notices.add(About::Phone(supi));
        if let Some(known) = self.phones.get_mut(supi) {
            let old = known.notice.replace(id);
            self.notices.remove(old, ctx);
        }
        self.send_notice(id, ctx);
    }

    /// Sends a notice, for the first time or again.
    fn send_notice(&mut self, id: u64, ctx: &mut Ctx<'_, Self>) {
        let Some(notice) = self.notices.waiting.get(&id).copied() else {
            return;
        };
        let content = match notice.about {
            About::Session(policy) => self.session_notice(RequestId(id), policy),
            About::Phone(supi) => self.phone_notice(RequestId(id), supi),
        };
        let Some((to, message)) = content else {
            return self.notices.remove(Some(id), ctx);
        };
        ctx.send(to, Message::Npcf(message));
        let pause = FIRST_PAUSE * (1 << notice.expiries);
        let timer = ctx.set_timer(pause, Timer::Repeat(id));
        if let Some(notice) = self.notices.waiting.get_mut(&id) {
            notice.timer = Some(timer);
        }
    }

    fn session_notice(
        &mut self,
        id: RequestId,
        policy: SmPolicyRef,
    ) -> Option<(NodeId, npcf::Message)> {
        let known = *self.association(policy)?;
        let supi = policy.supi;
        let monitoring = self.monitoring(supi);
        let operation = UpdateNotify {
            policy,
            context: known.context,
            decision: self.decide(supi, known.slice, known.subscribed),
            is_stopped: self.is_stopped(supi),
            // Otherwise it says nothing about that.
            counting: monitoring.map(|_| Counting { monitoring }),
            flows: self.flows.of(supi, policy.session, known.slice).to_vec(),
        };
        let message = npcf::Message::UpdateNotify(Request { id, operation });
        Some((known.smf, message))
    }

    fn phone_notice(&mut self, id: RequestId, supi: Supi) -> Option<(NodeId, npcf::Message)> {
        let &mut known = self.phones.get_mut(supi)?;
        let operation = UpdateAmPolicy {
            policy: AmPolicyRef {
                supi,
                number: known.number,
            },
            ue_ambr: known.subscribed.map(|it| self.decide_for_phone(supi, it)),
        };
        let message = npcf::Message::UpdateAmPolicy(Request { id, operation });
        Some((known.amf, message))
    }

    /// The notice or its answer may be lost.
    pub(crate) fn repeat(&mut self, id: u64, ctx: &mut Ctx<'_, Self>) {
        let Some(notice) = self.notices.waiting.get_mut(&id) else {
            return;
        };
        notice.expiries += 1;
        if notice.expiries < LAST_EXPIRY {
            return self.send_notice(id, ctx);
        }
        let about = notice.about;
        self.notices.waiting.remove(&id);
        match about {
            About::Session(policy) => {
                if let Some(known) = self.association(policy) {
                    known.notice = None;
                }
                let SmPolicyRef { supi, session, .. } = policy;
                ctx.emit(|| Event::ChangeUnanswered { supi, session });
            }
            About::Phone(supi) => {
                if let Some(known) = self.phones.get_mut(supi) {
                    known.notice = None;
                }
                ctx.emit(|| Event::LimitUnanswered { supi });
            }
        }
    }

    /// The timers of before a restart are gone.
    pub(crate) fn tell_all_again(&mut self, ctx: &mut Ctx<'_, Self>) {
        let ids: alloc::vec::Vec<_> = self.notices.waiting.keys().copied().collect();
        for id in ids {
            self.send_notice(id, ctx);
        }
    }
}
