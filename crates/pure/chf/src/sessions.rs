//! The data sessions that the CHF charges for, and what it has set aside for each.

use alloc::{collections::BTreeMap, vec::Vec};
use core::time::Duration;

use rusty_core_codec::sbi::{
    Arrival, Life, Request, RequestId, ResponseTo,
    nchf::{
        self, ChargingRef, Create, Created, Error, Granted, Notify, Release, Update, UsedUnits,
    },
    nsmf::SmContextRef,
};
use rusty_core_node::{Ctx, NodeId, TimerId};
use rusty_core_types::{PduSessionId, SmallMap, Supi};
use serde::{Deserialize, Serialize};

use crate::{Before, Charge, Chf, Event, Message, Phone, Timer, WhenEmpty, account::Account};

/// How long an SMF may take before it is told again. Each pause after that is twice as long as the one
/// before. Our choice, as for the notices of our PCF.
const FIRST_PAUSE: Duration = Duration::from_secs(2);
/// At this expiry the CHF gives up.
const LAST_EXPIRY: u8 = 8;
/// How many sessions of one phone may be known that another one replaced, without the SMF closing them.
/// A phone has at most 15 at a time (TS 24.007 §11.2.3.1b).
const MOST_REPLACED: usize = 16;

pub(crate) type Notices = BTreeMap<RequestId, ChargingRef>;

/// The sessions of a phone, by their numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Sessions(SmallMap<u64, Session>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Session {
    smf: NodeId,
    /// How the SMF names it.
    context: SmContextRef,
    id: PduSessionId,
    /// When the SMF asked, and the number of its request.
    asked: (Duration, RequestId),
    /// Whether the phone has a newer one with the same number. This one can only say what it used.
    is_replaced: bool,
    /// The last answer, for a copy of the request.
    granted: Granted,
    /// The last report that counted.
    last: Option<RequestId>,
    /// How many octets it may use that no other one can have.
    reserved: u64,
    /// If it wants more than it got: how much there was then.
    offered: Option<u64>,
    /// When it used what it has not reported yet, if that is not now.
    before: Option<Before>,
    notice: Option<Notice>,
    used: UsedUnits,
    charge: Charge,
}

/// The SMF has not said yet that it will ask again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Notice {
    id: RequestId,
    expiries: u8,
    timer: TimerId,
}

impl Sessions {
    pub(crate) fn len(&self) -> usize {
        self.open().count()
    }

    /// Those that no other one replaced.
    pub(crate) fn open(&self) -> impl Iterator<Item = u64> {
        let open = self.0.iter().filter(|(_, it)| !it.is_replaced);
        open.map(|(&number, _)| number)
    }

    /// The one that the phone gave this number.
    fn with_id(&self, id: PduSessionId) -> Option<(u64, &Session)> {
        let mut open = self.0.iter().filter(|(_, it)| !it.is_replaced);
        let (&number, session) = open.find(|(_, it)| it.id == id)?;
        Some((number, session))
    }

    /// How many octets are set aside for all of them.
    pub(crate) fn reserved(&self) -> u64 {
        let reserved = self.0.values().map(|it| it.reserved);
        reserved.fold(0, u64::saturating_add)
    }

    /// The phone got something. What was used until each session reports the next time is from before.
    pub(crate) fn settle(&mut self, before: Before) {
        for session in self.0.values_mut() {
            session.before = session.before.max(Some(before));
        }
    }

    pub(crate) fn lose_portions(&mut self) {
        for session in self.0.values_mut() {
            session.reserved = 0;
        }
    }

    /// How many octets a session could have, if it got all.
    fn available(&self, number: u64, account: &Account) -> u64 {
        let own = self.0.get(&number).map_or(0, |it| it.reserved);
        let others = self.reserved().saturating_sub(own);
        account.affordable().saturating_sub(others)
    }

    /// Those that got less than they wanted, and could have more now.
    fn could_have_more(&self, account: &Account) -> impl Iterator<Item = u64> {
        self.0.iter().filter_map(|(&number, session)| {
            let offered = session.offered.filter(|_| !session.is_replaced)?;
            (self.available(number, account) > offered).then_some(number)
        })
    }
}

impl Phone {
    fn session(&mut self, from: NodeId, number: u64) -> Result<&mut Session, Error> {
        let session = self.sessions.0.get_mut(&number);
        session.filter(|it| it.smf == from).ok_or(Error::NotFound)
    }

    /// Charges for what a session used since its last report.
    fn charge(&mut self, supi: Supi, number: u64, used: UsedUnits, ctx: &mut Ctx<'_, Chf>) {
        let Some(session) = self.sessions.0.get_mut(&number) else {
            return;
        };
        let charge = self.account.charge(used.total(), session.before.take());
        session.used = session.used.plus(used);
        session.charge = session.charge.plus(charge);
        session.reserved = 0;
        self.report(supi, ctx);
    }

    /// What each session can have: a portion, or an equal part of what there is. The size of the smallest
    /// part is our choice: without it, the sessions would share the last octets again and again.
    fn part(&self, portion: u64) -> u64 {
        let sessions = u64::try_from(self.sessions.len()).unwrap_or(u64::MAX);
        let part = self.account.affordable().div_ceil(sessions.max(1));
        part.max(portion.div_ceil(100)).min(portion)
    }

    /// The sessions that hold what another one lacks: more than their part, or something for a session
    /// that the phone has replaced.
    fn hold_too_much(&self, number: u64, portion: u64) -> Vec<u64> {
        let part = self.part(portion);
        let offered = self.sessions.0.get(&number).and_then(|it| it.offered);
        if offered.is_none_or(|offered| offered >= part) {
            return Vec::new();
        }
        let others = self.sessions.0.iter().filter(|(_, it)| {
            let fair = if it.is_replaced { 0 } else { part };
            it.reserved > fair
        });
        others.map(|(&other, _)| other).collect()
    }

    /// Sets something aside for a session.
    fn grant(&mut self, number: u64, portion: u64) -> Granted {
        let available = self.sessions.available(number, &self.account);
        let octets = self.part(portion).min(available);
        let is_all = octets == available;
        let has_no_end = self.account.when_empty() == WhenEmpty::LetPass;
        let Some(session) = self.sessions.0.get_mut(&number) else {
            return Granted::Last { octets: 0 };
        };
        session.offered = is_all.then_some(available);
        session.reserved = octets;
        session.granted = if !is_all {
            Granted::Portion {
                octets,
                // Time enough to ask while the rest is used. Our choice.
                threshold: octets / 5,
            }
        } else if has_no_end {
            // What it uses does not have to end with what there is, so nothing needs to be set aside.
            session.reserved = 0;
            Granted::Suspended {
                report_every: if octets == 0 { portion } else { octets },
            }
        } else {
            Granted::Last { octets }
        };
        session.granted
    }

    /// Forgets a session, and says what it cost.
    fn close(&mut self, charging: ChargingRef, notices: &mut Notices, ctx: &mut Ctx<'_, Chf>) {
        let Some(mut session) = self.sessions.0.remove(&charging.number) else {
            return;
        };
        session.forget_notice(notices, ctx);
        let Session {
            id, used, charge, ..
        } = session;
        ctx.emit(|| Event::SessionCharged {
            charging,
            session: id,
            used,
            charge,
        });
    }

    /// The phone has a new session with this number, so the old one is gone. What it used may still come,
    /// so what is set aside for it stays until then.
    fn replace(
        &mut self,
        supi: Supi,
        id: PduSessionId,
        notices: &mut Notices,
        ctx: &mut Ctx<'_, Chf>,
    ) {
        for session in self.sessions.0.values_mut().filter(|it| it.id == id) {
            session.is_replaced = true;
            session.forget_notice(notices, ctx);
        }
        let mut replaced = self.sessions.0.iter().filter(|(_, it)| it.is_replaced);
        let oldest = replaced.next().map(|(&number, _)| number);
        if replaced.count() >= MOST_REPLACED
            && let Some(number) = oldest
        {
            self.close(ChargingRef { supi, number }, notices, ctx);
        }
    }
}

impl Chf {
    /// Begins to charge for a session. It refuses a request that is older than the one for the session
    /// that it knows with this number, as our PCF does.
    pub(crate) fn create(
        &mut self,
        from: NodeId,
        request: &Request<Create>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Created, Error> {
        let &Create {
            supi,
            session,
            notify,
            originated,
            recovery_time,
            ..
        } = &request.operation;
        let asked = (originated, request.id);
        match self.peers.heard(from, recovery_time) {
            Life::Current => {}
            Life::New => self.forget_former_smf(from, ctx),
            Life::Former => return Err(Error::ChargingFailed),
        }
        let is_copy = self.questions.receive(from, request.id, ctx.now()) != Arrival::New;
        let number = self.new_number();
        let phone = self.phones.get_mut(&supi).ok_or(Error::UserUnknown)?;
        if let Some((number, known)) = phone.sessions.with_id(session) {
            if (known.smf, known.asked) == (from, asked) {
                return Ok(Created {
                    reference: ChargingRef { supi, number },
                    granted: known.granted,
                });
            }
            let is_older = if known.smf == from {
                asked < known.asked
            } else {
                asked.0 < known.asked.0
            };
            if is_older {
                return Err(Error::ChargingFailed);
            }
        }
        if is_copy {
            return Err(Error::ChargingFailed);
        }
        phone.replace(supi, session, &mut self.notices, ctx);
        let new = Session {
            smf: from,
            context: notify,
            id: session,
            asked,
            is_replaced: false,
            granted: Granted::Last { octets: 0 },
            last: None,
            reserved: 0,
            offered: None,
            before: None,
            notice: None,
            used: UsedUnits::default(),
            charge: Charge::default(),
        };
        phone.sessions.0.insert(number, new);
        let granted = phone.grant(number, self.portion);
        let reference = ChargingRef { supi, number };
        Ok(Created { reference, granted })
    }

    /// Charges for what was used, and gives more. A copy of the last request gets the same answer, and so
    /// does an older one, which its SMF does not wait for any more.
    pub(crate) fn update(
        &mut self,
        from: NodeId,
        request: &Request<Update>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Granted, Error> {
        let Update {
            charging: ChargingRef { supi, number },
            used,
        } = request.operation;
        let phone = self.phones.get_mut(&supi).ok_or(Error::NotFound)?;
        let session = phone.session(from, number)?;
        if session.last >= Some(request.id) {
            return Ok(session.granted);
        }
        session.last = Some(request.id);
        let is_replaced = session.is_replaced;
        phone.charge(supi, number, used, ctx);
        if is_replaced {
            return Ok(Granted::Last { octets: 0 });
        }
        Ok(phone.grant(number, self.portion))
    }

    /// If a session got less than its part, those that hold too much say what they used, and get less.
    /// Then there is more for this one. An SMF that does not have such a session any more says so.
    pub(crate) fn share(&mut self, charging: ChargingRef, ctx: &mut Ctx<'_, Self>) {
        let supi = charging.supi;
        let phone = self.phones.get(&supi);
        let others = phone.map(|it| it.hold_too_much(charging.number, self.portion));
        for number in others.unwrap_or_default() {
            self.notify(ChargingRef { supi, number }, ctx);
        }
    }

    /// Charges for what a session used in the end.
    pub(crate) fn release(
        &mut self,
        from: NodeId,
        Release { charging, used }: Release,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), Error> {
        let ChargingRef { supi, number } = charging;
        let phone = self.phones.get_mut(&supi).ok_or(Error::NotFound)?;
        phone.session(from, number)?;
        phone.charge(supi, number, used, ctx);
        phone.close(charging, &mut self.notices, ctx);
        Ok(())
    }

    /// An SMF restarted, so its sessions of before are gone.
    fn forget_former_smf(&mut self, smf: NodeId, ctx: &mut Ctx<'_, Self>) {
        ctx.emit(|| Event::PeerRestarted(smf));
        let supis: Vec<_> = self.phones.keys().copied().collect();
        for supi in supis {
            let Some(phone) = self.phones.get_mut(&supi) else {
                continue;
            };
            let former = phone.sessions.0.iter().filter(|(_, it)| it.smf == smf);
            let former: Vec<_> = former.map(|(&number, _)| number).collect();
            for number in former {
                phone.close(ChargingRef { supi, number }, &mut self.notices, ctx);
            }
            self.offer_more(supi, ctx);
        }
    }

    /// Tells the sessions that got too little to ask again, if there is more for them now.
    pub(crate) fn offer_more(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        let Some(phone) = self.phones.get(&supi) else {
            return;
        };
        let numbers = phone.sessions.could_have_more(&phone.account);
        let numbers: Vec<_> = numbers.collect();
        for number in numbers {
            self.notify(ChargingRef { supi, number }, ctx);
        }
    }

    fn session(&mut self, charging: ChargingRef) -> Option<&mut Session> {
        let phone = self.phones.get_mut(&charging.supi)?;
        phone.sessions.0.get_mut(&charging.number)
    }

    /// Has an SMF ask again (TS 32.290 §5.4.1). One that was told already and has not answered will ask
    /// anyway.
    pub(crate) fn notify(&mut self, charging: ChargingRef, ctx: &mut Ctx<'_, Self>) {
        let id = RequestId(self.new_number());
        if let Some(session) = self.session(charging)
            && session.notice.is_none()
        {
            session.send_notice(id, 0, charging, ctx);
            self.notices.insert(id, charging);
        }
    }

    /// The notice or its answer may be lost.
    pub(crate) fn repeat(&mut self, id: RequestId, ctx: &mut Ctx<'_, Self>) {
        let Some(&charging) = self.notices.get(&id) else {
            return;
        };
        let session = self.session(charging);
        let notice = session.and_then(|it| it.notice.map(|notice| (it, notice)));
        let Some((session, notice)) = notice else {
            return;
        };
        let expiries = notice.expiries + 1;
        if expiries < LAST_EXPIRY {
            return session.send_notice(id, expiries, charging, ctx);
        }
        session.notice = None;
        self.notices.remove(&id);
        ctx.emit(|| Event::NotifyUnanswered(charging));
    }

    /// The timers of before a restart are gone.
    pub(crate) fn notify_again(&mut self, ctx: &mut Ctx<'_, Self>) {
        let notices: Vec<_> = self.notices.iter().map(|(&id, &it)| (id, it)).collect();
        for (id, charging) in notices {
            if let Some(session) = self.session(charging)
                && let Some(notice) = session.notice
            {
                session.send_notice(id, notice.expiries, charging, ctx);
            }
        }
    }

    /// The SMF will ask again, or does not have the session.
    pub(crate) fn notified(
        &mut self,
        from: NodeId,
        response: &ResponseTo<Notify>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        // There can be several copies of an answer.
        let Some(&charging) = self.notices.get(&response.id) else {
            return;
        };
        let ChargingRef { supi, number } = charging;
        let Some(phone) = self.phones.get_mut(&supi) else {
            return;
        };
        let Ok(session) = phone.session(from, number) else {
            return ctx.emit(|| Event::Ignored);
        };
        session.forget_notice(&mut self.notices, ctx);
        if response.result.is_err() {
            // The SMF has lost it, for example because it started again.
            phone.close(charging, &mut self.notices, ctx);
            self.offer_more(supi, ctx);
        }
    }
}

impl Session {
    fn send_notice(
        &mut self,
        id: RequestId,
        expiries: u8,
        charging: ChargingRef,
        ctx: &mut Ctx<'_, Chf>,
    ) {
        let operation = Notify {
            charging,
            context: self.context,
        };
        let message = nchf::Message::Notify(Request { id, operation });
        ctx.send(self.smf, Message::Nchf(message));
        let pause = FIRST_PAUSE * (1 << expiries);
        self.notice = Some(Notice {
            id,
            expiries,
            timer: ctx.set_timer(pause, Timer::Repeat(id)),
        });
    }

    fn forget_notice(&mut self, notices: &mut Notices, ctx: &mut Ctx<'_, Chf>) {
        if let Some(notice) = self.notice.take() {
            notices.remove(&notice.id);
            ctx.cancel_timer(notice.timer);
        }
    }
}
