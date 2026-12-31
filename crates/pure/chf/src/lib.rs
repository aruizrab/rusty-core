//! Charging function (CHF).
//!
//! [`Chf`] is the state machine. It knows what a phone has: data that its contract includes, a price
//! for more, and money. Before a data session uses something, its SMF asks, and gets a portion
//! (TS 32.290 §5.3.2.3 and TS 32.255 §5.2.2.2):
//!
//! ```text
//! SMF                                    CHF
//!  │── Create, for each session ─────────>│ sets a portion aside
//!  │<── so much, ask again before the end │
//!  │── Update: what was used ────────────>│ charges for that, and sets more aside
//!  │<── so much ──────────────────────────│
//!  │<── Notify: ask again ────────────────│ there is more, or a new period began
//!  │── Release: what was used ───────────>│ charges for that, and has the rest back
//! ```
//!
//! # What a session gets
//!
//! At most one portion of the size that the operator chose, and at most an equal part of what the phone
//! has, if several sessions use something. One that has used nothing for some time gets little. What is
//! set aside for one session is not there for another one, so
//! together they cannot use more than there is. If a session gets less than its part because others hold
//! more than theirs, the CHF has those ask again. When a session gives something back, those that got
//! too little hear of it.
//!
//! The CHF charges only for what was used: first for the included data, then for whole units at the
//! price of the contract. What is left of a unit stays for the next session and the next period.
//!
//! # When there is nothing left
//!
//! Nothing passes any more, or everything passes and costs nothing, as the [`Terms`] say. A new period,
//! more data or more money ends that. What was used before does not count for them.
//!
//! # When something fails
//!
//! An SMF repeats a request until it is answered. The CHF recognizes a copy by its number, charges once,
//! and gives the same answer (TS 32.290 §5.5.2). It repeats its own messages too. If an SMF restarts, it
//! has lost what was used and not reported. The CHF notices it at the next request, and closes the
//! sessions of before.
//!
//! If the CHF restarts, it still has what it knew about data and money, but not what it had set aside.
//!
//! # What it leaves out
//!
//! - All traffic of a session is one rating group.
//! - It knows no prices that depend on the time, the place or the service.
//! - A portion is not limited in time.
//! - It writes no charging data records in a standard format. [`Event::SessionCharged`] says what would be in
//!   one.

#![no_std]

extern crate alloc;

mod account;
mod sessions;

use alloc::{
    collections::{BTreeMap, btree_map::Entry},
    vec::Vec,
};
use core::fmt;

use rusty_core_codec::sbi::{
    AnsweredRequests, Peers, RequestId,
    nchf::{self, ChargingRef, Error, UsedUnits},
};
use rusty_core_node::{Ctx, HideKeys, Input, Node, NodeId, Time};
use rusty_core_types::{Money, PduSessionId, Supi};
use serde::{Deserialize, Serialize};

use account::{Account, Before};
pub use account::{Charge, Terms, WhenEmpty};
use sessions::{Notices, Sessions};

/// What an operator decides about a CHF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// How many octets a session gets at a time, at least one.
    pub portion: u64,
    /// The phones that it charges for.
    pub phones: BTreeMap<Supi, Terms>,
}

/// What somebody does with the account of a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    /// A phone that nobody knew before has a contract. One that is known already keeps what it has.
    AddPhone {
        /// The phone.
        supi: Supi,
        /// What the contract says.
        terms: Terms,
    },
    /// Somebody bought more data for a phone. It lasts until the period ends.
    AddData {
        /// The phone.
        supi: Supi,
        /// How many octets.
        amount: u64,
    },
    /// Included data of a phone is gone, without anybody using it.
    UseUpData {
        /// The phone.
        supi: Supi,
        /// How many octets, or all if absent.
        amount: Option<u64>,
    },
    /// A new period begins for a phone. Later ones keep their times.
    RenewData {
        /// The phone.
        supi: Supi,
    },
    /// Somebody paid for a phone.
    AddMoney {
        /// The phone.
        supi: Supi,
        /// How much.
        amount: Money,
    },
}

/// What the CHF and its peers send each other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// To or from an SMF.
    Nchf(nchf::Message),
    /// From somebody who may change accounts.
    Command(Command),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::Nchf(message) => Self::Nchf(message.without_keys()),
            Self::Command(command) => Self::Command(command.without_keys()),
        }
    }
}

impl HideKeys for Command {
    /// None of them carries a key.
    fn without_keys(&self) -> Self {
        // Without `..`, so that a new field has to be considered here.
        match self {
            Self::AddPhone { supi: _, terms: _ }
            | Self::AddData { supi: _, amount: _ }
            | Self::UseUpData { supi: _, amount: _ }
            | Self::RenewData { supi: _ }
            | Self::AddMoney { supi: _, amount: _ } => *self,
        }
    }
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nchf(message) => message.fmt(f),
            Self::Command(command) => command.fmt(f),
        }
    }
}

/// The timers of the CHF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// A new period begins for a phone.
    Renew(Supi),
    /// Data sessions of a phone may be idle, so that others can have what they hold.
    Share(Supi),
    /// The [`Notify`](nchf::Notify) with this number has no answer yet.
    Repeat(RequestId),
}

/// What the CHF reports about itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// A phone has used up its included data. Now it pays.
    DataUsedUp {
        /// The phone.
        supi: Supi,
    },
    /// A phone does not have enough money for the next octet.
    MoneyUsedUp {
        /// The phone.
        supi: Supi,
        /// What is left, which is less than the price.
        balance: Money,
    },
    /// Somebody bought more data for a phone.
    DataAdded {
        /// The phone.
        supi: Supi,
        /// How many octets.
        amount: u64,
        /// How many it has now.
        left: u64,
    },
    /// Data of a phone was taken away.
    DataTaken {
        /// The phone.
        supi: Supi,
        /// How many octets.
        amount: u64,
        /// How many it has now.
        left: u64,
    },
    /// A new period began for a phone, with the full amount.
    PeriodBegan {
        /// The phone.
        supi: Supi,
        /// How many octets it has now.
        included: u64,
    },
    /// Somebody paid for a phone.
    MoneyAdded {
        /// The phone.
        supi: Supi,
        /// How much.
        amount: Money,
        /// What it has now. `None` if it pays later, and then this changes nothing.
        balance: Option<Money>,
    },
    /// A data session is over, and this is what it cost.
    SessionCharged {
        /// Its phone and number.
        charging: ChargingRef,
        /// The number that the phone gave it.
        session: PduSessionId,
        /// What it used, as far as its SMF said.
        used: UsedUnits,
        /// What that was charged as.
        charge: Charge,
    },
    /// An SMF restarted, and does not have the sessions of its former life any more.
    PeerRestarted(NodeId),
    /// An SMF never answered that it should ask again.
    NotifyUnanswered(ChargingRef),
    /// It refused a request.
    Refused(Error),
    /// It dropped a message that a CHF does not expect.
    Ignored,
}

/// The state of a CHF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chf {
    portion: u64,
    phones: BTreeMap<Supi, Phone>,
    /// When the SMFs started.
    peers: Peers,
    /// The latest requests for new sessions, so that a copy does not open one again.
    questions: AnsweredRequests<()>,
    /// The session of each notice that has no answer yet.
    notices: Notices,
    /// The number of the next session or notice.
    next: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Phone {
    account: Account,
    sessions: Sessions,
    /// Whether it was reported that this is used up.
    is_data_over: bool,
    is_money_over: bool,
    /// Whether [`Timer::Share`] runs.
    looks_again: bool,
}

impl Phone {
    fn new(account: Account) -> Self {
        Self {
            account,
            sessions: Sessions::default(),
            is_data_over: false,
            is_money_over: false,
            looks_again: false,
        }
    }

    /// Reports once what is used up now, and forgets that when there is something again.
    fn report(&mut self, supi: Supi, ctx: &mut Ctx<'_, Chf>) {
        let is_data_over = self.account.included_left() == 0;
        if is_data_over && !self.is_data_over {
            ctx.emit(|| Event::DataUsedUp { supi });
        }
        self.is_data_over = is_data_over;
        let is_money_over = self.account.affordable() == 0;
        if is_money_over && !self.is_money_over {
            let balance = self.account.balance().unwrap_or_default();
            ctx.emit(|| Event::MoneyUsedUp { supi, balance });
        }
        self.is_money_over = is_money_over;
    }
}

impl Chf {
    /// Creates a CHF that knows no session yet.
    #[must_use]
    pub fn new(config: Config) -> Self {
        let phone = |(supi, terms)| (supi, Phone::new(Account::new(terms, Time::ZERO)));
        Self {
            portion: config.portion.max(1),
            phones: config.phones.into_iter().map(phone).collect(),
            peers: Peers::default(),
            questions: AnsweredRequests::default(),
            notices: Notices::default(),
            next: 0,
        }
    }

    /// The number of sessions that it knows.
    #[must_use]
    pub fn sessions(&self) -> usize {
        self.phones.values().map(|it| it.sessions.len()).sum()
    }

    const fn new_number(&mut self) -> u64 {
        let number = self.next;
        self.next += 1;
        number
    }

    fn obey(&mut self, command: Command, ctx: &mut Ctx<'_, Self>) {
        let supi = match command {
            Command::AddPhone { supi, terms } => {
                if let Entry::Vacant(free) = self.phones.entry(supi) {
                    free.insert(Phone::new(Account::new(terms, ctx.now())));
                    self.start_phone(supi, ctx);
                }
                return;
            }
            Command::RenewData { supi } => return self.renew(supi, ctx),
            Command::AddData { supi, .. }
            | Command::UseUpData { supi, .. }
            | Command::AddMoney { supi, .. } => supi,
        };
        let Some(phone) = self.phones.get_mut(&supi) else {
            return;
        };
        let Phone {
            account, sessions, ..
        } = phone;
        let had_nothing = account.affordable() == 0;
        match command {
            Command::AddData { amount, .. } => {
                account.add_data(amount);
                let left = account.included_left();
                ctx.emit(|| Event::DataAdded { supi, amount, left });
            }
            Command::UseUpData { amount, .. } => {
                let amount = account.take_data(amount);
                let left = account.included_left();
                ctx.emit(|| Event::DataTaken { supi, amount, left });
                if amount > 0 {
                    sessions.settle(Before::Taken);
                    phone.report(supi, ctx);
                    self.ask_all(supi, ctx);
                }
                return;
            }
            Command::AddMoney { amount, .. } => {
                account.add_money(amount);
                let balance = account.balance();
                ctx.emit(|| Event::MoneyAdded {
                    supi,
                    amount,
                    balance,
                });
            }
            Command::AddPhone { .. } | Command::RenewData { .. } => {}
        }
        let has_no_end = account.when_empty() == WhenEmpty::LetPass;
        if had_nothing {
            sessions.settle(Before::Supply);
        }
        phone.report(supi, ctx);
        if had_nothing && has_no_end {
            // What passes from now on is not free any more.
            self.ask_all(supi, ctx);
        }
        self.offer_more(supi, ctx);
    }

    /// A new period begins. All sessions say what they used until now, so that it does not count for the
    /// new one.
    fn renew(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        let Some(phone) = self.phones.get_mut(&supi) else {
            return;
        };
        let included = phone.account.renew();
        ctx.emit(|| Event::PeriodBegan { supi, included });
        // Without included data, that is worth a report in each period.
        phone.is_data_over = false;
        phone.report(supi, ctx);
        phone.sessions.settle(Before::Period);
        self.ask_all(supi, ctx);
    }

    /// Has all sessions say what they used until now, and gives them something new.
    fn ask_all(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        let phone = self.phones.get(&supi);
        let all: Vec<_> = phone.map_or_else(Vec::new, |it| it.sessions.open().collect());
        for number in all {
            self.notify(ChargingRef { supi, number }, ctx);
        }
    }

    fn renewal_is_due(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        let now = ctx.now();
        let Some(phone) = self.phones.get_mut(&supi) else {
            return;
        };
        let has_begun = phone.account.periods.has_begun(now);
        if let Some(pause) = phone.account.periods.until_next(now) {
            ctx.set_timer(pause, Timer::Renew(supi));
        }
        if has_begun {
            self.renew(supi, ctx);
        }
    }

    /// At the start, and after a restart, which ends all timers.
    fn start_phone(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        if let Some(phone) = self.phones.get_mut(&supi) {
            phone.report(supi, ctx);
        }
        self.renewal_is_due(supi, ctx);
        self.offer_more(supi, ctx);
    }

    fn receive(&mut self, from: NodeId, message: nchf::Message, ctx: &mut Ctx<'_, Self>) {
        let (supi, answer, error, number) = match message {
            nchf::Message::Create(request) => {
                let supi = request.operation.supi;
                let result = self.create(from, &request, ctx);
                let number = result.ok().map(|created| created.reference.number);
                let error = result.err();
                let answer = nchf::Message::CreateResponse(request.respond(result));
                (supi, answer, error, number)
            }
            nchf::Message::Update(request) => {
                let ChargingRef { supi, number } = request.operation.charging;
                let result = self.update(from, &request, ctx);
                let error = result.err();
                let answer = nchf::Message::UpdateResponse(request.respond(result));
                (supi, answer, error, Some(number))
            }
            nchf::Message::Release(request) => {
                let supi = request.operation.charging.supi;
                let result = self.release(from, request.operation, ctx);
                let error = result.err();
                let answer = nchf::Message::ReleaseResponse(request.respond(result));
                (supi, answer, error, None)
            }
            nchf::Message::NotifyResponse(response) => {
                return self.notified(from, &response, ctx);
            }
            nchf::Message::CreateResponse(_)
            | nchf::Message::UpdateResponse(_)
            | nchf::Message::ReleaseResponse(_)
            | nchf::Message::Notify(_) => return ctx.emit(|| Event::Ignored),
        };
        if let Some(error) = error {
            ctx.emit(|| Event::Refused(error));
        }
        ctx.send(from, Message::Nchf(answer));
        if let Some(number) = number {
            self.share(ChargingRef { supi, number }, ctx);
        }
        self.offer_more(supi, ctx);
    }
}

impl Node for Chf {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    /// It keeps everything on a disk, but not what it had set aside.
    fn restart_after(&mut self, before: &Self) {
        self.clone_from(before);
        for phone in self.phones.values_mut() {
            phone.sessions.lose_portions();
            phone.looks_again = false;
        }
    }

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match input {
            Input::Start => {
                self.notify_again(ctx);
                let phones: Vec<_> = self.phones.keys().copied().collect();
                for supi in phones {
                    self.start_phone(supi, ctx);
                }
            }
            Input::Message { from, message } => match message {
                Message::Command(command) => self.obey(command, ctx),
                Message::Nchf(message) => self.receive(from, message, ctx),
            },
            Input::Timer(Timer::Renew(supi)) => self.renewal_is_due(supi, ctx),
            Input::Timer(Timer::Share(supi)) => self.share_again(supi, ctx),
            Input::Timer(Timer::Repeat(id)) => self.repeat(id, ctx),
        }
    }
}
