//! Policy control function (PCF).
//!
//! [`Pcf`] is the state machine. It tells the SMF what a data session may do: how much it may
//! use, how its first flow is treated, and which packets take a short way (TS 29.512 §4.2). Its operator
//! can change that for all sessions of a slice, and the open ones follow (§4.2.3.2):
//!
//! ```text
//! SMF                                    PCF
//!  │── CreateSmPolicy, for each session ─>│ what the subscription allows
//!  │<── what the session may do ──────────│
//!  │<── UpdateNotify, for each session ───│ after a command
//!  │── DeleteSmPolicy ───────────────────>│ the session is gone
//! ```
//!
//! In the same way, it tells the AMF how much all sessions of a phone may use together (TS 29.507
//! §4.2.2.3.3), if the subscription has a limit for that.
//!
//! # What a session may do
//!
//! What its subscription allows, unless the operator changed something for its slice. That counts
//! then, also if it is more. A change says only what is different, and one slice has at most one
//! change at a time.
//!
//! Apart from that, the operator can let some packets of a slice leave the network at another place
//! than the rest (TS 29.512 §4.2.6.2.6.2). The SMF knows the places, and says if a session has no way there.
//!
//! # Included data
//!
//! A contract can include an amount of data. The SMF then reports what the sessions of the phone use, and
//! when it is used up, they get slower or stop, until a new period begins or data is added (TS 23.503
//! §6.2.1.7). What the operator changed for a slice or for all phones counts before a slower rate, but
//! cannot undo a stop. See [`Allowance`].
//!
//! # When a message is lost
//!
//! The PCF tells an SMF or an AMF of a change again until it answers, each time with what counts by
//! then. If nobody answers for more than eight minutes, it gives up and reports that.
//!
//! # When an SMF or an AMF restarts
//!
//! It has lost its sessions or phones then. The PCF notices it when it asks for the next policy,
//! which says when it started, and forgets the older ones (TS 29.512 §4.2.2.16 and TS 23.527
//! §6.4.2).
//!
//! # What it leaves out
//!
//! - Its only rule for single flows (PCC rule) is about the way they take, and a slice has at most one.
//!   So no flow has a guaranteed rate.
//! - It goes by neither the place nor the time when it chooses that way.
//! - It does not know subscribers, and has no UDR to ask.
//! - It tells an AMF only how much all sessions of a phone may use together, and no other policy
//!   for phones (TS 29.507 §4.2.2.3).
//! - An SMF that refuses a change is not asked again. The session stays as it is.

#![no_std]

extern crate alloc;

mod allowance;
mod notices;
mod phones;

use alloc::{boxed::Box, collections::BTreeMap, vec::Vec};
use core::{fmt, time::Duration};

use rusty_core_codec::{
    sbi::{
        AnsweredRequests, Arrival, Life, Peers, Request, RequestId, ResponseTo,
        npcf::{
            self, AmError, CreateSmPolicy, Error, SessionRule, SmPolicy, SmPolicyRef, SteeringRule,
            UpdateNotify,
        },
        nsmf::SmContextRef,
        nudm::DefaultQos,
    },
    session::{Ambr, BitRate, FiveQi},
};
use rusty_core_node::{Ctx, HideKeys, Input, Node, NodeId};
use rusty_core_types::{PduSessionId, SmallMap, Snssai, Supi};
use serde::{Deserialize, Serialize};

use allowance::Accounts;
pub use allowance::{Allowance, Then};
use notices::Notices;
pub use phones::Limit;
use phones::Phones;

/// What is different from the subscription.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// The most that a session may send.
    pub uplink: Option<BitRate>,
    /// The most that it may receive.
    pub downlink: Option<BitRate>,
    /// How its first flow is treated.
    pub five_qi: Option<FiveQi>,
}

impl Change {
    fn apply(self, subscribed: SessionRule) -> SessionRule {
        let SessionRule { ambr, default_qos } = subscribed;
        SessionRule {
            ambr: Ambr {
                downlink: self.downlink.unwrap_or(ambr.downlink),
                uplink: self.uplink.unwrap_or(ambr.uplink),
            },
            default_qos: DefaultQos {
                five_qi: self.five_qi.unwrap_or(default_qos.five_qi),
                ..default_qos
            },
        }
    }
}

/// What an operator tells the PCF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    /// Decide something else for a slice. This replaces an earlier change of it.
    Change {
        /// The slice.
        slice: Snssai,
        /// What is different.
        change: Change,
    },
    /// Go by the subscriptions again.
    Revert {
        /// The slice.
        slice: Snssai,
    },
    /// Decide how much all data sessions of a phone may use together, for all phones. This replaces
    /// an earlier limit.
    LimitPhones(Limit),
    /// Go by the subscriptions again for that.
    EndLimit,
    /// The subscription of a new phone includes an amount of data, from now on. This does nothing for a phone that
    /// has one already.
    AddAllowance {
        /// The phone.
        supi: Supi,
        /// How much, and what comes then.
        allowance: Allowance,
    },
    /// Somebody bought more data for a phone. It lasts until the period ends. This and the next two do
    /// nothing for a phone whose contract includes no amount.
    AddData {
        /// The phone.
        supi: Supi,
        /// How many octets.
        amount: u64,
    },
    /// Take data from a phone, although it did not use it.
    UseUpData {
        /// The phone.
        supi: Supi,
        /// How many octets. If absent, all that is left.
        amount: Option<u64>,
    },
    /// Begin a new period for a phone now. Later ones keep their times.
    RenewData {
        /// The phone.
        supi: Supi,
    },
    /// Let some packets of a slice leave the network elsewhere. This replaces an earlier rule of it.
    Split {
        /// The slice.
        slice: Snssai,
        /// Which packets, and where.
        rule: Box<SteeringRule>,
    },
    /// Let all packets of a slice take the same way again.
    Join {
        /// The slice.
        slice: Snssai,
    },
}

/// What the PCF and its peers send each other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// To the PCF, from whoever operates it.
    Command(Command),
    /// To or from an SMF or an AMF.
    Npcf(npcf::Message),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::Command(command) => Self::Command(command.without_keys()),
            Self::Npcf(message) => Self::Npcf(message.without_keys()),
        }
    }
}

impl HideKeys for Command {
    /// None of them carries a key.
    fn without_keys(&self) -> Self {
        match self {
            Self::Change {
                slice: _,
                change:
                    Change {
                        uplink: _,
                        downlink: _,
                        five_qi: _,
                    },
            }
            | Self::Revert { slice: _ }
            | Self::LimitPhones(Limit {
                uplink: _,
                downlink: _,
            })
            | Self::EndLimit
            | Self::AddAllowance {
                supi: _,
                allowance:
                    Allowance {
                        included: _,
                        used_before: _,
                        renews_every: _,
                        first_renewal: _,
                        then:
                            Then::Stop
                            | Then::SlowDown {
                                session: _,
                                phone: _,
                            },
                    },
            }
            | Self::AddData { supi: _, amount: _ }
            | Self::UseUpData { supi: _, amount: _ }
            | Self::RenewData { supi: _ }
            | Self::Split { slice: _, rule: _ }
            | Self::Join { slice: _ } => self.clone(),
        }
    }
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(command) => command.fmt(f),
            Self::Npcf(message) => message.fmt(f),
        }
    }
}

/// The timers of the PCF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// A new period begins for a phone.
    Renew(Supi),
    /// The notice with this number has no answer yet.
    Repeat(u64),
}

/// What the PCF reports about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// Something else counts for a slice now.
    PolicyChanged {
        /// The slice.
        slice: Snssai,
        /// What is different.
        change: Change,
        /// How many open sessions this changes.
        sessions: u32,
    },
    /// The subscriptions count again.
    PolicyReverted {
        /// The slice.
        slice: Snssai,
        /// How many open sessions this changes.
        sessions: u32,
    },
    /// Some packets of a slice leave the network elsewhere now, in the sessions that have a way there.
    TrafficSplit {
        /// The slice.
        slice: Snssai,
        /// Which packets, and where.
        rule: Box<SteeringRule>,
        /// How many open sessions this concerns.
        sessions: u32,
    },
    /// All packets of a slice take the same way again.
    TrafficJoined {
        /// The slice.
        slice: Snssai,
        /// How many open sessions this concerns.
        sessions: u32,
    },
    /// An SMF did not take over a change.
    ChangeRefused {
        /// The phone.
        supi: Supi,
        /// Its session.
        session: PduSessionId,
        /// Why.
        error: Error,
    },
    /// An SMF or an AMF restarted, and does not have the sessions or phones of its former life
    /// any more.
    PeerRestarted(NodeId),
    /// All data sessions of a phone together may use another rate now.
    PhonesLimited {
        /// What is different.
        limit: Limit,
        /// How many registered phones this changes.
        phones: u32,
    },
    /// The subscriptions count for that again.
    LimitEnded {
        /// How many registered phones this changes.
        phones: u32,
    },
    /// An AMF did not take over such a limit.
    LimitRefused {
        /// The phone.
        supi: Supi,
        /// Why.
        error: AmError,
    },
    /// An SMF never answered a change, so the session may still go by what counted before.
    ChangeUnanswered {
        /// The phone.
        supi: Supi,
        /// Its session.
        session: PduSessionId,
    },
    /// The same for an AMF and a phone.
    LimitUnanswered {
        /// The phone.
        supi: Supi,
    },
    /// A phone has used up its data. Now it is slower or stopped.
    DataUsedUp {
        /// The phone.
        supi: Supi,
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
    /// It refused a request of an SMF.
    Refused(Error),
    /// It refused a request of an AMF.
    AmfRefused(AmError),
    /// It dropped a message that a PCF does not expect.
    Ignored,
}

/// The state of a PCF.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pcf {
    /// What the operator changed.
    changes: BTreeMap<Snssai, Change>,
    /// The packets that take another way.
    steering: BTreeMap<Snssai, Box<SteeringRule>>,
    /// The sessions that it knows.
    associations: BTreeMap<Supi, SmallMap<PduSessionId, Association>>,
    phones: Phones,
    accounts: Accounts,
    notices: Notices,
    /// When the SMFs and AMFs started that ask for policies.
    peers: Peers,
    /// The questions of late, so that a copy does not bring back what was deleted since. An answer is
    /// not kept, because the policy can change meanwhile.
    questions: AnsweredRequests<()>,
    /// The number of the next session or phone.
    next_association: u64,
}

fn count<T>(concerned: &[T]) -> u32 {
    u32::try_from(concerned.len()).unwrap_or(u32::MAX)
}

/// Whether a request is from before another one. A sender can ask twice at the same time, and then its
/// numbers tell. Those of different senders say nothing.
fn is_older(
    request: (Duration, RequestId),
    from: NodeId,
    known: (Duration, RequestId),
    known_from: NodeId,
) -> bool {
    if from == known_from {
        request < known
    } else {
        request.0 < known.0
    }
}

/// What the PCF knows about a session (TS 29.512 §4.2.2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Association {
    number: u64,
    smf: NodeId,
    /// How the SMF names it.
    context: SmContextRef,
    slice: Snssai,
    subscribed: SessionRule,
    /// When the SMF asked, and the number of its request.
    asked: (Duration, RequestId),
    /// The last notice about it, if that has no answer yet.
    notice: Option<u64>,
}

impl Pcf {
    /// Creates a PCF that knows no session yet, and goes by the subscriptions.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same, with phones whose contract includes an amount of data.
    #[must_use]
    pub fn with_allowances(phones: impl IntoIterator<Item = (Supi, Allowance)>) -> Self {
        Self {
            accounts: Accounts::new(phones),
            ..Self::default()
        }
    }

    /// The number of sessions that it knows.
    #[must_use]
    pub fn sessions(&self) -> usize {
        self.associations.values().map(SmallMap::len).sum()
    }

    /// The number of phones that it knows.
    #[must_use]
    pub fn phones(&self) -> usize {
        self.phones.len()
    }

    /// What a session may do now.
    fn decide(&self, supi: Supi, slice: Snssai, subscribed: SessionRule) -> SessionRule {
        let change = self.changes.get(&slice).copied().unwrap_or_default();
        change.apply(self.accounts.of_session(supi, subscribed))
    }

    /// An open session.
    fn association(&mut self, policy: SmPolicyRef) -> Option<&mut Association> {
        let sessions = self.associations.get_mut(&policy.supi)?;
        let known = sessions.get_mut(&policy.session)?;
        (known.number == policy.number).then_some(known)
    }

    /// The open sessions of a phone.
    fn sessions_of(&self, supi: Supi) -> Vec<SmPolicyRef> {
        let sessions = self.associations.get(&supi);
        let sessions = sessions.into_iter().flat_map(SmallMap::iter);
        let policy = |(&session, known): (_, &Association)| SmPolicyRef {
            supi,
            session,
            number: known.number,
        };
        sessions.map(policy).collect()
    }

    /// Decides what a new session may do (TS 29.512 §4.2.2.2). It refuses a request that is older
    /// than the one for the session that it knows with this number (§4.2.7.1).
    fn create(
        &mut self,
        from: NodeId,
        request: &Request<CreateSmPolicy>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<SmPolicy, Error> {
        let &CreateSmPolicy {
            supi,
            session,
            slice,
            subscribed,
            notify,
            originated,
            recovery_time,
            ..
        } = &request.operation;
        let asked = (originated, request.id);
        match self.peers.heard(from, recovery_time) {
            Life::Current => {}
            Life::New => self.forget_former_smf(from, ctx),
            Life::Former => return Err(Error::LateOverlappingRequest),
        }
        let is_copy = self.questions.receive(from, request.id, ctx.now()) != Arrival::New;
        let of_phone = self.associations.get(&supi);
        let known = of_phone.and_then(|sessions| sessions.get(&session));
        let is_known = known.is_some_and(|known| (known.smf, known.asked) == (from, asked));
        if is_copy && !is_known {
            return Err(Error::LateOverlappingRequest);
        }
        if known.is_some_and(|known| is_older(asked, from, known.asked, known.smf)) {
            return Err(Error::LateOverlappingRequest);
        }
        // The same request again means the same session, so the answer is the same.
        let repeated = known.filter(|known| (known.smf, known.context) == (from, notify));
        let number = repeated.map_or(self.next_association, |known| known.number);
        if repeated.is_none() {
            self.next_association += 1;
        }
        // The SMF may have gone on with the first answer, and then only the notice tells it more.
        let unanswered = repeated.and_then(|known| known.notice);
        let association = Association {
            number,
            smf: from,
            context: notify,
            slice,
            subscribed,
            asked,
            notice: unanswered,
        };
        // A phone has only one session with this number, so an old one is gone.
        let sessions = self.associations.entry(supi).or_default();
        let old = sessions.insert(session, association);
        if unanswered.is_none() {
            self.notices.remove(old.and_then(|old| old.notice), ctx);
        }
        let reference = SmPolicyRef {
            supi,
            session,
            number,
        };
        self.count_session(reference, from, ctx);
        Ok(SmPolicy {
            reference,
            decision: self.decide(supi, slice, subscribed),
            is_stopped: self.is_stopped(supi),
            monitoring: self.monitoring(supi),
            steering: self.steering.get(&slice).cloned(),
        })
    }

    /// An SMF restarted, so its sessions of before are gone (TS 29.512 §4.2.2.16).
    fn forget_former_smf(&mut self, smf: NodeId, ctx: &mut Ctx<'_, Self>) {
        ctx.emit(|| Event::PeerRestarted(smf));
        let notices = &mut self.notices;
        self.associations.retain(|_, sessions| {
            sessions.retain(|_, known| {
                let stays = known.smf != smf;
                if !stays {
                    notices.remove(known.notice, ctx);
                }
                stays
            });
            !sessions.is_empty()
        });
        self.accounts.forget_all_of(smf);
    }

    /// Returns whether it knew the session.
    fn forget(&mut self, policy: SmPolicyRef, ctx: &mut Ctx<'_, Self>) -> bool {
        if self.association(policy).is_none() {
            return false;
        }
        let Some(sessions) = self.associations.get_mut(&policy.supi) else {
            return false;
        };
        let known = sessions.remove(&policy.session);
        if sessions.is_empty() {
            self.associations.remove(&policy.supi);
        }
        self.notices
            .remove(known.and_then(|known| known.notice), ctx);
        true
    }

    /// Does what the operator says.
    fn obey(&mut self, command: Command, ctx: &mut Ctx<'_, Self>) {
        match command {
            Command::Change { slice, change } => {
                let before = self.changes.insert(slice, change).unwrap_or_default();
                let concerned = self.concerned(slice, before, change);
                let sessions = count(&concerned);
                ctx.emit(|| Event::PolicyChanged {
                    slice,
                    change,
                    sessions,
                });
                self.tell_about_sessions(concerned, ctx);
            }
            Command::Revert { slice } => {
                let before = self.changes.remove(&slice).unwrap_or_default();
                let concerned = self.concerned(slice, before, Change::default());
                let sessions = count(&concerned);
                ctx.emit(|| Event::PolicyReverted { slice, sessions });
                self.tell_about_sessions(concerned, ctx);
            }
            Command::Split { slice, rule } => {
                let before = self.steering.insert(slice, rule.clone());
                let is_new = before.as_ref() != Some(&rule);
                let concerned = self.of_slice(slice, is_new);
                let sessions = count(&concerned);
                ctx.emit(|| Event::TrafficSplit {
                    slice,
                    rule,
                    sessions,
                });
                self.tell_about_sessions(concerned, ctx);
            }
            Command::Join { slice } => {
                let before = self.steering.remove(&slice);
                let concerned = self.of_slice(slice, before.is_some());
                let sessions = count(&concerned);
                ctx.emit(|| Event::TrafficJoined { slice, sessions });
                self.tell_about_sessions(concerned, ctx);
            }
            Command::LimitPhones(limit) => self.limit_phones(Some(limit), ctx),
            Command::EndLimit => self.limit_phones(None, ctx),
            Command::AddAllowance { supi, allowance } => self.add_allowance(supi, allowance, ctx),
            Command::AddData { supi, amount } => self.add_data(supi, amount, ctx),
            Command::UseUpData { supi, amount } => self.use_up_data(supi, amount, ctx),
            Command::RenewData { supi } => self.renew_data(supi, ctx),
        }
    }

    /// The open sessions of a slice that may do something else after a change (TS 29.512 §4.2.3.2).
    fn concerned(&self, slice: Snssai, before: Change, after: Change) -> Vec<SmPolicyRef> {
        self.sessions_where(|supi, known| {
            let rule = self.accounts.of_session(supi, known.subscribed);
            known.slice == slice && before.apply(rule) != after.apply(rule)
        })
    }

    /// All open sessions of a slice, or none unless something `is_new` for them.
    fn of_slice(&self, slice: Snssai, is_new: bool) -> Vec<SmPolicyRef> {
        self.sessions_where(|_, known| is_new && known.slice == slice)
    }

    fn sessions_where(&self, fits: impl Fn(Supi, &Association) -> bool) -> Vec<SmPolicyRef> {
        let mut concerned = Vec::new();
        for (&supi, sessions) in &self.associations {
            for (&session, known) in sessions.iter() {
                if fits(supi, known) {
                    concerned.push(SmPolicyRef {
                        supi,
                        session,
                        number: known.number,
                    });
                }
            }
        }
        concerned
    }

    fn tell_about_sessions(&mut self, sessions: Vec<SmPolicyRef>, ctx: &mut Ctx<'_, Self>) {
        for policy in sessions {
            self.tell_about_session(policy, ctx);
        }
    }

    /// An SMF says whether it does what the PCF decided.
    fn notified(
        &mut self,
        from: NodeId,
        response: &ResponseTo<UpdateNotify>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        // The answers to earlier notices do not count any more.
        let Some(policy) = self.notices.session(response.id) else {
            return;
        };
        let known = self.association(policy);
        let Some(known) = known.filter(|known| known.smf == from) else {
            return ctx.emit(|| Event::Ignored);
        };
        let notice = known.notice.take();
        self.notices.remove(notice, ctx);
        let Err(error) = response.result else {
            return;
        };
        if error == Error::ResourceContextNotFound {
            // The SMF has lost it, for example because it started again.
            self.forget(policy, ctx);
        }
        let SmPolicyRef { supi, session, .. } = policy;
        ctx.emit(|| Event::ChangeRefused {
            supi,
            session,
            error,
        });
    }

    fn receive(&mut self, from: NodeId, message: npcf::Message, ctx: &mut Ctx<'_, Self>) {
        let answer = match message {
            npcf::Message::CreateSmPolicy(request) => {
                let result = self.create(from, &request, ctx);
                if let Err(error) = result {
                    ctx.emit(|| Event::Refused(error));
                }
                npcf::Message::CreateSmPolicyResponse(request.respond(result))
            }
            npcf::Message::UpdateSmPolicy(request) => {
                let result = self.used(&request, ctx);
                if let Err(error) = result {
                    ctx.emit(|| Event::Refused(error));
                }
                npcf::Message::UpdateSmPolicyResponse(request.respond(result))
            }
            npcf::Message::DeleteSmPolicy(request) => {
                let result = self.delete(&request, ctx);
                if let Err(error) = result {
                    ctx.emit(|| Event::Refused(error));
                }
                npcf::Message::DeleteSmPolicyResponse(request.respond(result))
            }
            npcf::Message::UpdateNotifyResponse(response) => {
                return self.notified(from, &response, ctx);
            }
            npcf::Message::CreateAmPolicy(request) => {
                let result = self.create_for_phone(from, &request, ctx);
                if let Err(error) = result {
                    ctx.emit(|| Event::AmfRefused(error));
                }
                npcf::Message::CreateAmPolicyResponse(request.respond(result))
            }
            npcf::Message::DeleteAmPolicy(request) => {
                let result = self.delete_phone(request.operation, ctx);
                if let Err(error) = result {
                    ctx.emit(|| Event::AmfRefused(error));
                }
                npcf::Message::DeleteAmPolicyResponse(request.respond(result))
            }
            npcf::Message::UpdateAmPolicyResponse(response) => {
                return self.phone_notified(from, &response, ctx);
            }
            npcf::Message::CreateSmPolicyResponse(_)
            | npcf::Message::UpdateNotify(_)
            | npcf::Message::UpdateSmPolicyResponse(_)
            | npcf::Message::DeleteSmPolicyResponse(_)
            | npcf::Message::CreateAmPolicyResponse(_)
            | npcf::Message::UpdateAmPolicy(_)
            | npcf::Message::DeleteAmPolicyResponse(_) => return ctx.emit(|| Event::Ignored),
        };
        ctx.send(from, Message::Npcf(answer));
    }
}

impl Node for Pcf {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    /// It keeps everything on a disk, so that open sessions still follow the policy.
    fn restart_after(&mut self, before: &Self) {
        self.clone_from(before);
    }

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match input {
            Input::Start => {
                self.tell_all_again(ctx);
                self.start_accounts(ctx);
            }
            Input::Message { from, message } => match message {
                Message::Command(command) => self.obey(command, ctx),
                Message::Npcf(message) => self.receive(from, message, ctx),
            },
            Input::Timer(Timer::Renew(supi)) => self.renewal_is_due(supi, ctx),
            Input::Timer(Timer::Repeat(id)) => self.repeat(id, ctx),
        }
    }
}
