//! What whole phones may do, which the AMF asks (TS 29.507 §4.2). So far, that is how much all data
//! sessions of a phone may use together.

use alloc::{collections::BTreeMap, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    sbi::{
        Arrival, Life, Request, RequestId, ResponseTo,
        npcf::{
            self, AmError, AmPolicy, AmPolicyRef, CreateAmPolicy, DeleteAmPolicy, UpdateAmPolicy,
        },
    },
    session::{Ambr, BitRate},
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::Supi;
use serde::{Deserialize, Serialize};

use crate::{Event, Notices, Pcf, is_older};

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
    fn apply(self, subscribed: Ambr) -> Ambr {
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
    /// Which phone each notice was about that has no answer yet.
    notices: BTreeMap<u64, Supi>,
}

/// What the PCF knows about a phone (TS 29.507 §4.2.2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Phone {
    number: u64,
    amf: NodeId,
    /// What its subscription allows, if that has a limit. Otherwise the PCF decides nothing.
    subscribed: Option<Ambr>,
    /// When the AMF asked, and the number of its request.
    asked: (Duration, RequestId),
    /// The last notice about it, if that has no answer yet.
    notice: Option<u64>,
}

impl Phones {
    pub(crate) fn len(&self) -> usize {
        self.known.len()
    }

    fn forget(&mut self, supi: Supi) {
        let known = self.known.remove(&supi);
        if let Some(notice) = known.and_then(|known| known.notice) {
            self.notices.remove(&notice);
        }
    }

    /// An AMF restarted, so its phones of before are gone (TS 23.527 §6.4.2).
    fn forget_all_of(&mut self, amf: NodeId) {
        let notices = &mut self.notices;
        self.known.retain(|_, known| {
            let stays = known.amf != amf;
            if let (false, Some(notice)) = (stays, known.notice) {
                notices.remove(&notice);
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
                self.phones.forget_all_of(from);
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
        self.phones.forget(supi);
        let phone = Phone {
            number,
            amf: from,
            subscribed: request.operation.ue_ambr,
            asked,
            notice: None,
        };
        self.phones.known.insert(supi, phone);
        Ok(AmPolicy {
            reference: AmPolicyRef { supi, number },
            ue_ambr: request
                .operation
                .ue_ambr
                .map(|it| self.phones.limit.apply(it)),
        })
    }

    /// Forgets a phone (TS 29.507 §4.2.5).
    pub(crate) fn delete_phone(&mut self, request: DeleteAmPolicy) -> Result<(), AmError> {
        let AmPolicyRef { supi, number } = request.policy;
        let known = self.phones.known.get(&supi);
        known
            .filter(|known| known.number == number)
            .ok_or(AmError::PolicyAssociationNotFound)?;
        self.phones.forget(supi);
        Ok(())
    }

    /// Limits all phones, and returns what the AMFs have to know: what each may do now, if that is
    /// something else (TS 29.507 §4.2.4.2).
    pub(crate) fn limit_phones(&mut self, limit: Limit) -> Notices {
        let before = core::mem::replace(&mut self.phones.limit, limit);
        let mut notices = Vec::new();
        for (&supi, phone) in &mut self.phones.known {
            let Some(subscribed) = phone.subscribed else {
                continue;
            };
            let ambr = limit.apply(subscribed);
            if ambr == before.apply(subscribed) {
                continue;
            }
            let id = self.next_request;
            self.next_request += 1;
            if let Some(old) = phone.notice.replace(id) {
                self.phones.notices.remove(&old);
            }
            self.phones.notices.insert(id, supi);
            let policy = AmPolicyRef {
                supi,
                number: phone.number,
            };
            let operation = UpdateAmPolicy {
                policy,
                ue_ambr: Some(ambr),
            };
            let id = RequestId(id);
            let notice = npcf::Message::UpdateAmPolicy(Request { id, operation });
            notices.push((phone.amf, notice));
        }
        notices
    }

    /// An AMF says whether it does what the PCF decided.
    pub(crate) fn phone_notified(
        &mut self,
        from: NodeId,
        response: &ResponseTo<UpdateAmPolicy>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let RequestId(id) = response.id;
        // The answers to earlier notices do not count any more.
        let Some(&supi) = self.phones.notices.get(&id) else {
            return;
        };
        let known = self.phones.known.get_mut(&supi);
        let Some(known) = known.filter(|known| known.amf == from) else {
            return ctx.emit(|| Event::Ignored);
        };
        known.notice = None;
        self.phones.notices.remove(&id);
        let Err(error) = response.result else {
            return;
        };
        if error == AmError::ResourceContextNotFound {
            // The AMF has lost it, for example because it started again.
            self.phones.forget(supi);
        }
        ctx.emit(|| Event::LimitRefused { supi, error });
    }
}
