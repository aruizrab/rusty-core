//! What whole phones may do, which the AMF asks (TS 29.507 §4.2). So far, that is how much all data
//! sessions of a phone may use together.

use alloc::{collections::BTreeMap, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    sbi::{
        Arrival, Life, Request, RequestId, ResponseTo,
        npcf::{AmError, AmPolicy, AmPolicyRef, CreateAmPolicy, DeleteAmPolicy, UpdateAmPolicy},
    },
    session::{Ambr, BitRate},
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::Supi;
use serde::{Deserialize, Serialize};

use crate::{Event, Pcf, count, is_older, notices::Notices};

/// How much all data sessions of a phone may use together, as far as it is different from the
/// subscription.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limit {
    /// The most that they may send.
    pub uplink: Option<BitRate>,
    /// The most that they may receive.
    pub downlink: Option<BitRate>,
}

impl Limit {
    pub(crate) fn apply(self, subscribed: Ambr) -> Ambr {
        Ambr {
            downlink: self.downlink.unwrap_or(subscribed.downlink),
            uplink: self.uplink.unwrap_or(subscribed.uplink),
        }
    }
}

/// The registered phones, as far as an AMF asked about them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Phones {
    /// What the operator changed.
    limit: Limit,
    known: BTreeMap<Supi, Phone>,
}

/// What the PCF knows about a phone (TS 29.507 §4.2.2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Phone {
    pub(crate) number: u64,
    pub(crate) amf: NodeId,
    /// What its subscription allows, if that has a limit. Otherwise the PCF decides nothing.
    pub(crate) subscribed: Option<Ambr>,
    /// When the AMF asked, and the number of its request.
    asked: (Duration, RequestId),
    /// The last notice about it, if that has no answer yet.
    pub(crate) notice: Option<u64>,
}

impl Phones {
    pub(crate) fn len(&self) -> usize {
        self.known.len()
    }

    pub(crate) fn get_mut(&mut self, supi: Supi) -> Option<&mut Phone> {
        self.known.get_mut(&supi)
    }

    /// Whether the PCF decides something about a phone.
    pub(crate) fn has_limit(&self, supi: Supi) -> bool {
        let known = self.known.get(&supi);
        known.is_some_and(|known| known.subscribed.is_some())
    }

    /// An AMF restarted, so its phones of before are gone (TS 23.527 §6.4.2).
    fn forget_all_of(&mut self, amf: NodeId, notices: &mut Notices, ctx: &mut Ctx<'_, Pcf>) {
        self.known.retain(|_, known| {
            let stays = known.amf != amf;
            if !stays {
                notices.remove(known.notice, ctx);
            }
            stays
        });
    }
}

impl Pcf {
    /// Decides what a phone may do that registers. It refuses a request that is older than the one
    /// that it knows, like one for a session.
    pub(crate) fn create_for_phone(
        &mut self,
        from: NodeId,
        request: &Request<CreateAmPolicy>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<AmPolicy, AmError> {
        let &CreateAmPolicy {
            supi,
            originated,
            recovery_time,
            ..
        } = &request.operation;
        let asked = (originated, request.id);
        match self.peers.heard(from, recovery_time) {
            Life::Current => {}
            Life::New => {
                ctx.emit(|| Event::PeerRestarted(from));
                self.phones.forget_all_of(from, &mut self.notices, ctx);
            }
            Life::Former => return Err(AmError::LateOverlappingRequest),
        }
        let is_copy = self.questions.receive(from, request.id, ctx.now()) != Arrival::New;
        let known = self.phones.known.get(&supi);
        let is_known = known.is_some_and(|known| (known.amf, known.asked) == (from, asked));
        if is_copy && !is_known {
            return Err(AmError::LateOverlappingRequest);
        }
        if known.is_some_and(|known| is_older(asked, from, known.asked, known.amf)) {
            return Err(AmError::LateOverlappingRequest);
        }
        // The same request again means the same registration. After another one, the AMF may still
        // want to delete what it had before.
        let repeated = known.filter(|known| (known.amf, known.asked) == (from, asked));
        let number = repeated.map_or(self.next_association, |known| known.number);
        if repeated.is_none() {
            self.next_association += 1;
        }
        // The AMF may have gone on with the first answer, and then only the notice tells it more.
        let unanswered = repeated.and_then(|known| known.notice);
        if unanswered.is_none() {
            self.forget_phone(supi, ctx);
        }
        let phone = Phone {
            number,
            amf: from,
            subscribed: request.operation.ue_ambr,
            asked,
            notice: unanswered,
        };
        self.phones.known.insert(supi, phone);
        Ok(AmPolicy {
            reference: AmPolicyRef { supi, number },
            ue_ambr: (request.operation.ue_ambr).map(|it| self.decide_for_phone(supi, it)),
        })
    }

    /// How much all sessions of a phone may use together now.
    pub(crate) fn decide_for_phone(&self, supi: Supi, subscribed: Ambr) -> Ambr {
        let limit = self.phones.limit;
        limit.apply(self.accounts.of_phone(supi, subscribed))
    }

    fn forget_phone(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        let known = self.phones.known.remove(&supi);
        self.notices
            .remove(known.and_then(|known| known.notice), ctx);
    }

    /// Forgets a phone (TS 29.507 §4.2.5).
    pub(crate) fn delete_phone(
        &mut self,
        request: DeleteAmPolicy,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), AmError> {
        let AmPolicyRef { supi, number } = request.policy;
        let known = self.phones.known.get(&supi);
        known
            .filter(|known| known.number == number)
            .ok_or(AmError::PolicyAssociationNotFound)?;
        self.forget_phone(supi, ctx);
        Ok(())
    }

    /// Limits all phones, or not any more. The AMFs have to know what each may do now, if that is
    /// something else (TS 29.507 §4.2.4.2).
    pub(crate) fn limit_phones(&mut self, limit: Option<Limit>, ctx: &mut Ctx<'_, Self>) {
        let after = limit.unwrap_or_default();
        let before = core::mem::replace(&mut self.phones.limit, after);
        let known = self.phones.known.iter();
        let concerned = known.filter(|&(&supi, phone)| {
            phone.subscribed.is_some_and(|subscribed| {
                let ambr = self.accounts.of_phone(supi, subscribed);
                before.apply(ambr) != after.apply(ambr)
            })
        });
        let concerned: Vec<_> = concerned.map(|(&supi, _)| supi).collect();
        let phones = count(&concerned);
        ctx.emit(|| match limit {
            Some(limit) => Event::PhonesLimited { limit, phones },
            None => Event::LimitEnded { phones },
        });
        for supi in concerned {
            self.tell_about_phone(supi, ctx);
        }
    }

    /// An AMF says whether it does what the PCF decided.
    pub(crate) fn phone_notified(
        &mut self,
        from: NodeId,
        response: &ResponseTo<UpdateAmPolicy>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        // The answers to earlier notices do not count any more.
        let Some(supi) = self.notices.phone(response.id) else {
            return;
        };
        let known = self.phones.known.get_mut(&supi);
        let Some(known) = known.filter(|known| known.amf == from) else {
            return ctx.emit(|| Event::Ignored);
        };
        let notice = known.notice.take();
        self.notices.remove(notice, ctx);
        let Err(error) = response.result else {
            return;
        };
        if error == AmError::ResourceContextNotFound {
            // The AMF has lost it, for example because it started again.
            self.forget_phone(supi, ctx);
        }
        ctx.emit(|| Event::LimitRefused { supi, error });
    }
}
