//! How much data a phone may use, and what happens after that (TS 23.503 §6.2.1.7).
//!
//! The PCF keeps one amount for each phone with such a contract, for all its sessions together. The
//! SMF reports what they use, and the PCF subtracts it. When nothing is left, it decides anew: the
//! phone gets slower, or nothing passes any more. A new period or more data undoes that.
//!
//! # Several sessions
//!
//! Each open session may use an equal part of what is left before the SMF reports it. After each
//! report, the parts are smaller, and the SMF hears of that for the other sessions too. So together,
//! they use hardly more than there is, whichever of them is busy.
//!
//! # What a report counts for
//!
//! The PCF has the usage counted under a key, and takes a new one when a period begins or when data is
//! added after the end. So what was used before does not count for the new amount, although it is
//! reported after that.
//!
//! An SMF repeats a report until it is answered, so it can arrive twice. The numbers of its reports
//! only grow, so the PCF recognizes a copy. A report can also arrive when the phone has opened its
//! session anew already. That is another association, so the PCF knows both.

use alloc::{
    collections::{BTreeMap, btree_map::Entry},
    vec::Vec,
};
use core::time::Duration;

use rusty_core_codec::sbi::{
    Request, RequestId,
    npcf::{
        Counting, DeleteSmPolicy, Error, Monitoring, SessionRule, SmPolicyRef, UpdateSmPolicy, Used,
    },
};
use rusty_core_codec::session::Ambr;
use rusty_core_node::{Ctx, NodeId, Time};
use rusty_core_types::{Gather as _, SmallMap, Supi};
use serde::{Deserialize, Serialize};

use crate::{Change, Event, Limit, Pcf, Timer};

/// How many associations of one phone may be known that ended without the SMF saying so. This only
/// happens if an SMF gives up. A phone has at most 15 sessions (TS 24.007 §11.2.3.1b).
const MOST_FORMER: usize = 16;

/// The data that a contract includes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allowance {
    /// How many octets the phone may use in each period, in both directions together.
    pub included: u64,
    /// How many of them are gone at the start.
    pub used_before: u64,
    /// After this time, a new period begins. If absent, none does.
    pub renews_every: Option<Duration>,
    /// When that happens first, since the start. If absent, after one period.
    pub first_renewal: Option<Duration>,
    /// What happens when it is used up.
    pub then: Then,
}

/// What happens when the data of a phone is used up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Then {
    /// Nothing passes any more. The phone keeps its sessions.
    Stop,
    /// It gets slower or less important.
    SlowDown {
        /// What is different for each session.
        session: Change,
        /// What is different for all of them together.
        phone: Limit,
    },
}

/// What the PCF knows about the data of a phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Account {
    terms: Allowance,
    /// How many octets are left.
    left: u64,
    /// Whether nothing is, and the PCF has decided anew.
    is_over: bool,
    /// Under which key the usage counts for this amount.
    key: u32,
    /// How often the PCF told an SMF how to count.
    decisions: u64,
    /// When the next period begins.
    renewal: Option<Time>,
    /// The associations that can still report something, by their numbers.
    reporting: SmallMap<u64, Reporting>,
}

/// An association that can report something.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Reporting {
    smf: NodeId,
    /// The last report that counted.
    last: Option<RequestId>,
}

impl Account {
    /// The contract counts from now on.
    fn new(terms: Allowance, now: Time) -> Self {
        let first = terms.first_renewal.or(terms.renews_every);
        Self {
            terms,
            left: terms.included.saturating_sub(terms.used_before),
            is_over: false,
            key: 1,
            decisions: 0,
            renewal: first.map(|first| now.after(first)),
            reporting: SmallMap::default(),
        }
    }

    /// More data after the end, or a new period.
    const fn begin_anew(&mut self, left: u64) {
        self.left = left;
        self.is_over = false;
        self.key = self.key.saturating_add(1);
    }
}

/// The phones whose contract includes an amount of data.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Accounts(BTreeMap<Supi, Account>);

impl Accounts {
    pub(crate) fn new(phones: impl IntoIterator<Item = (Supi, Allowance)>) -> Self {
        let account = |(supi, terms)| (supi, Account::new(terms, Time::ZERO));
        Self(phones.into_iter().map(account).gather())
    }

    /// What happens to a phone now, if it has used up its data.
    fn then(&self, supi: Supi) -> Option<Then> {
        let account = self.0.get(&supi).filter(|account| account.is_over);
        account.map(|account| account.terms.then)
    }

    /// What a session may do, before the operator changes something.
    pub(crate) fn of_session(&self, supi: Supi, subscribed: SessionRule) -> SessionRule {
        match self.then(supi) {
            Some(Then::SlowDown { session, .. }) => session.apply(subscribed),
            Some(Then::Stop) | None => subscribed,
        }
    }

    /// The same for all sessions of a phone together.
    pub(crate) fn of_phone(&self, supi: Supi, subscribed: Ambr) -> Ambr {
        match self.then(supi) {
            Some(Then::SlowDown { phone, .. }) => phone.apply(subscribed),
            Some(Then::Stop) | None => subscribed,
        }
    }

    /// An SMF has lost its sessions, so it reports nothing about them.
    pub(crate) fn forget_all_of(&mut self, smf: NodeId) {
        for account in self.0.values_mut() {
            account.reporting.retain(|_, known| known.smf != smf);
        }
    }

    /// Takes what a session used, and returns whether it knows the session. The same report counts
    /// once.
    fn take(&mut self, policy: SmPolicyRef, id: RequestId, used: &[Used]) -> Option<Taken> {
        let account = self.0.get_mut(&policy.supi)?;
        let known = account.reporting.get_mut(&policy.number)?;
        // One about something else can overtake one with usage, which still has to count then.
        if used.is_empty() || known.last >= Some(id) {
            return Some(Taken::Nothing);
        }
        known.last = Some(id);
        let used = used.iter().filter(|used| used.key == account.key);
        let octets = used.map(|used| used.total()).fold(0, u64::saturating_add);
        if octets == 0 || account.is_over {
            return Some(Taken::Nothing);
        }
        account.left = account.left.saturating_sub(octets);
        Some(Taken::Something)
    }
}

enum Taken {
    Nothing,
    Something,
}

impl Pcf {
    /// Whether nothing of a phone may pass.
    pub(crate) fn is_stopped(&self, supi: Supi) -> bool {
        self.accounts.then(supi) == Some(Then::Stop)
    }

    /// Decides how the usage of each session of a phone is counted from now on, if at all.
    pub(crate) fn monitoring(&mut self, supi: Supi) -> Option<Monitoring> {
        let account = self.accounts.0.get_mut(&supi)?;
        let sessions = self.associations.get(&supi).map_or(1, SmallMap::len);
        let sessions = u64::try_from(sessions).unwrap_or(u64::MAX).max(1);
        account.decisions += 1;
        Some(Monitoring {
            key: account.key,
            // With nothing left, only the end is of interest.
            threshold: account.left.div_ceil(sessions),
            number: account.decisions,
        })
    }

    /// A phone opened a session, so there is less for each of the others.
    pub(crate) fn count_session(
        &mut self,
        policy: SmPolicyRef,
        smf: NodeId,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(account) = self.accounts.0.get_mut(&policy.supi) else {
            return;
        };
        if account.reporting.contains_key(&policy.number) {
            return;
        }
        let known = Reporting { smf, last: None };
        account.reporting.insert(policy.number, known);
        let open = self.associations.get(&policy.supi);
        let is_open = |number| open.is_some_and(|open| open.values().any(|it| it.number == number));
        let former = account.reporting.keys().copied();
        let former: Vec<_> = former.filter(|&number| !is_open(number)).collect();
        if let Some(surplus) = former.len().checked_sub(MOST_FORMER) {
            for number in former.iter().take(surplus) {
                account.reporting.remove(number);
            }
        }
        if !account.is_over {
            self.tell_sessions(policy.supi, Some(policy), ctx);
        }
    }

    /// Takes a report of what a session used, and says how it goes on (TS 29.512 §4.2.4.10).
    pub(crate) fn used(
        &mut self,
        request: &Request<UpdateSmPolicy>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Counting, Error> {
        // If a rule has no effect there, this PCF has no other place for the packets.
        let UpdateSmPolicy {
            policy,
            used,
            failed: _,
        } = &request.operation;
        if !self.take(*policy, request.id, used, ctx) {
            // It wants no reports about this phone.
            self.association(*policy)
                .ok_or(Error::PolicyAssociationNotFound)?;
        }
        Ok(Counting {
            monitoring: self.monitoring(policy.supi),
        })
    }

    /// Forgets a session, which says what it used in the end (TS 29.512 §4.2.5.2 and §4.2.5.3).
    pub(crate) fn delete(
        &mut self,
        request: &Request<DeleteSmPolicy>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), Error> {
        let DeleteSmPolicy { policy, used } = &request.operation;
        // Before the usage counts, because this session needs to hear nothing any more.
        let is_open = self.forget(*policy, ctx);
        let is_known = self.take(*policy, request.id, used, ctx);
        if let Some(account) = self.accounts.0.get_mut(&policy.supi) {
            account.reporting.remove(&policy.number);
        }
        if is_open || is_known {
            Ok(())
        } else {
            Err(Error::PolicyAssociationNotFound)
        }
    }

    /// Returns whether the phone has an amount of data and the session counts for it.
    fn take(
        &mut self,
        policy: SmPolicyRef,
        id: RequestId,
        used: &[Used],
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let taken = self.accounts.take(policy, id, used);
        if let Some(Taken::Something) = taken {
            // The answer tells this session, unless more changes than how it is counted.
            self.less_is_left(policy.supi, Some(policy), ctx);
        }
        taken.is_some()
    }

    /// Decides anew if nothing is left. Otherwise there is less for each session.
    fn less_is_left(&mut self, supi: Supi, except: Option<SmPolicyRef>, ctx: &mut Ctx<'_, Self>) {
        let Some(account) = self.accounts.0.get_mut(&supi) else {
            return;
        };
        if account.left > 0 {
            return self.tell_sessions(supi, except, ctx);
        }
        account.is_over = true;
        ctx.emit(|| Event::DataUsedUp { supi });
        self.tell_all(supi, ctx);
    }

    /// Other rates count for a phone now, or it is stopped or not any more.
    fn tell_all(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        self.tell_sessions(supi, None, ctx);
        let then = self.accounts.0.get(&supi).map(|account| account.terms.then);
        if let Some(Then::SlowDown { phone, .. }) = then
            && phone != Limit::default()
            && self.phones.has_limit(supi)
        {
            self.tell_about_phone(supi, ctx);
        }
    }

    fn tell_sessions(&mut self, supi: Supi, except: Option<SmPolicyRef>, ctx: &mut Ctx<'_, Self>) {
        for policy in self.sessions_of(supi) {
            if Some(policy) != except {
                self.tell_about_session(policy, ctx);
            }
        }
    }

    /// Somebody bought more data. It lasts until the period ends.
    pub(crate) fn add_data(&mut self, supi: Supi, amount: u64, ctx: &mut Ctx<'_, Self>) {
        let Some(account) = self.accounts.0.get_mut(&supi) else {
            return;
        };
        let was_over = account.is_over && amount > 0;
        if was_over {
            account.begin_anew(amount);
        } else {
            account.left = account.left.saturating_add(amount);
        }
        let left = account.left;
        ctx.emit(|| Event::DataAdded { supi, amount, left });
        // Otherwise the sessions report earlier than they have to, and hear of it then.
        if was_over {
            self.tell_all(supi, ctx);
        }
    }

    /// Takes data away without anybody using it: so many octets, or all.
    pub(crate) fn use_up_data(&mut self, supi: Supi, amount: Option<u64>, ctx: &mut Ctx<'_, Self>) {
        let Some(account) = self.accounts.0.get_mut(&supi) else {
            return;
        };
        let amount = amount.unwrap_or(u64::MAX).min(account.left);
        account.left -= amount;
        let left = account.left;
        ctx.emit(|| Event::DataTaken { supi, amount, left });
        if amount > 0 {
            self.less_is_left(supi, None, ctx);
        }
    }

    /// A new period begins with the full amount.
    pub(crate) fn renew_data(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        let Some(account) = self.accounts.0.get_mut(&supi) else {
            return;
        };
        let was_over = account.is_over;
        let included = account.terms.included;
        account.begin_anew(included);
        ctx.emit(|| Event::PeriodBegan { supi, included });
        if included == 0 {
            account.is_over = true;
            ctx.emit(|| Event::DataUsedUp { supi });
        }
        if was_over == account.is_over {
            self.tell_sessions(supi, None, ctx);
        } else {
            self.tell_all(supi, ctx);
        }
    }

    /// It is time for a new period. After a restart, that can be late, and several may have begun
    /// meanwhile.
    pub(crate) fn renewal_is_due(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        let now = ctx.now();
        let account = self.accounts.0.get_mut(&supi);
        let Some((account, due)) = account.and_then(|it| it.renewal.map(|due| (it, due))) else {
            return;
        };
        if due > now {
            ctx.set_timer(due.since(now), Timer::Renew(supi));
            return;
        }
        let nanos = |time: Duration| u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
        let every = account.terms.renews_every.map(nanos);
        account.renewal = every.filter(|&every| every > 0).map(|every| {
            let into_period = nanos(now.since(due)) % every;
            now.after(Duration::from_nanos(every - into_period))
        });
        if let Some(next) = account.renewal {
            ctx.set_timer(next.since(now), Timer::Renew(supi));
        }
        self.renew_data(supi, ctx);
    }

    /// At the start, and after a restart, which ends all timers.
    pub(crate) fn start_accounts(&mut self, ctx: &mut Ctx<'_, Self>) {
        let phones: Vec<_> = self.accounts.0.keys().copied().collect();
        for supi in phones {
            self.start_account(supi, ctx);
        }
    }

    fn start_account(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        if let Some(account) = self.accounts.0.get_mut(&supi)
            && account.left == 0
            && !account.is_over
        {
            account.is_over = true;
            ctx.emit(|| Event::DataUsedUp { supi });
        }
        self.renewal_is_due(supi, ctx);
    }

    /// A phone that nobody knew before has a contract that includes data. One that has such a contract already keeps
    /// it.
    pub(crate) fn add_allowance(
        &mut self,
        supi: Supi,
        allowance: Allowance,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Entry::Vacant(free) = self.accounts.0.entry(supi) {
            free.insert(Account::new(allowance, ctx.now()));
            self.start_account(supi, ctx);
        }
    }
}
