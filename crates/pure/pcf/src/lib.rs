//! Policy control function (PCF).
//!
//! [`Pcf`] is the state machine. It tells the SMF what a data session may do: how much it may
//! use, and how its first flow is treated (TS 29.512 §4.2). Its operator can change that for all
//! sessions of a slice, and the open ones follow (§4.2.3.2):
//!
//! ```text
//! SMF                                    PCF
//!  │── CreateSmPolicy, for each session ─>│ what the subscription allows
//!  │<── what the session may do ──────────│
//!  │<── UpdateNotify, for each session ───│ after Change or Revert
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
//! Some of its packets can have [flows of their own](FlowsOfPhones), also with a guaranteed rate. The
//! operator says that for each phone, because no subscription in the UDM does. A change of a slice is
//! only about the ordinary flow.
//!
//! # When an SMF or an AMF restarts
//!
//! It has lost its sessions or phones then. The PCF notices it when it asks for the next policy,
//! which says when it started, and forgets the older ones (TS 29.512 §4.2.2.16 and TS 23.527
//! §6.4.2).
//!
//! # What it leaves out
//!
//! - It does not know subscribers, and has no UDR to ask.
//! - It tells an AMF only how much all sessions of a phone may use together, and no other policy
//!   for phones (TS 29.507 §4.2.2.3).
//! - An SMF that refuses a change is not asked again. The session stays as it is.
//! - It never asks an SMF how much a session uses, and wants no more reports if one comes (#772).
//! - It tells the SMF of a change once, and does not notice if that is lost (#625).

#![no_std]

extern crate alloc;

mod flows;
mod phones;

use alloc::{collections::BTreeMap, vec::Vec};
use core::{fmt, time::Duration};

use rusty_core_codec::{
    sbi::{
        AnsweredRequests, Arrival, Life, Peers, Request, RequestId, ResponseTo,
        npcf::{
            self, AmError, Counting, CreateSmPolicy, DeleteSmPolicy, Error, SessionRule, SmPolicy,
            SmPolicyRef, UpdateNotify,
        },
        nsmf::SmContextRef,
        nudm::DefaultQos,
    },
    session::{Ambr, BitRate, FiveQi, PriorityLevel},
};
use rusty_core_node::{Ctx, HideKeys, Input, Node, NodeId};
use rusty_core_types::{PduSessionId, SmallMap, Snssai, Supi};
use serde::{Deserialize, Serialize};

pub use flows::{FlowsOfKind, FlowsOfPhones, FlowsOfSessions};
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
    /// Whether its first flow goes before others in a full cell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<PriorityLevel>,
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
                priority: self.priority.or(default_qos.priority),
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
    /// Give data sessions other flows of their own.
    SetFlows(FlowsOfPhones),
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
    /// None of them carries a key.
    fn without_keys(&self) -> Self {
        match self {
            Self::Command(
                Command::Change {
                    slice: _,
                    change:
                        Change {
                            uplink: _,
                            downlink: _,
                            five_qi: _,
                            priority: _,
                        },
                }
                | Command::Revert { slice: _ }
                | Command::LimitPhones(Limit {
                    uplink: _,
                    downlink: _,
                })
                | Command::EndLimit
                | Command::SetFlows(FlowsOfPhones {
                    kinds: _,
                    phones: _,
                }),
            ) => self.clone(),
            Self::Npcf(message) => Self::Npcf(message.without_keys()),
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

/// The PCF sets no timers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {}

/// What the PCF reports about itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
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
    /// Data sessions of some phones have other flows of their own now.
    FlowsChanged {
        /// How many open sessions this changes.
        sessions: u32,
    },
    /// An AMF did not take over such a limit.
    LimitRefused {
        /// The phone.
        supi: Supi,
        /// Why.
        error: AmError,
    },
    /// It refused a request of an SMF.
    Refused(Error),
    /// It refused a request of an AMF.
    AmfRefused(AmError),
    /// It dropped a message that a PCF does not expect.
    Ignored,
}

/// Messages, and whom they are for.
type Notices = Vec<(NodeId, npcf::Message)>;

/// The state of a PCF.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pcf {
    /// What the operator changed.
    changes: BTreeMap<Snssai, Change>,
    /// The flows that sessions have besides the ordinary one.
    flows: FlowsOfPhones,
    /// The sessions that it knows.
    associations: BTreeMap<Supi, SmallMap<PduSessionId, Association>>,
    /// Which session each notice was about that has no answer yet.
    notices: BTreeMap<u64, SmPolicyRef>,
    phones: Phones,
    /// When the SMFs and AMFs started that ask for policies.
    peers: Peers,
    /// The questions of late, so that a copy does not bring back what was deleted since. An answer is
    /// not kept, because the policy can change meanwhile.
    questions: AnsweredRequests<()>,
    /// The number of the next session or phone.
    next_association: u64,
    /// The number of the next request to an SMF or an AMF.
    next_request: u64,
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

    /// The same, but these phones have flows of their own.
    #[must_use]
    pub fn with_flows(flows: FlowsOfPhones) -> Self {
        let mut pcf = Self::new();
        pcf.flows.set(flows);
        pcf
    }

    /// As [`Command::SetFlows`], but without telling anybody. So it must not change the flows of a session
    /// that is open.
    pub fn know_flows(&mut self, flows: FlowsOfPhones) {
        self.flows.set(flows);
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

    fn decide(&self, slice: Snssai, subscribed: SessionRule) -> SessionRule {
        let change = self.changes.get(&slice).copied().unwrap_or_default();
        change.apply(subscribed)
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
        let association = Association {
            number,
            smf: from,
            context: notify,
            slice,
            subscribed,
            asked,
            notice: None,
        };
        // A phone has only one session with this number, so an old one is gone.
        let sessions = self.associations.entry(supi).or_default();
        let old = sessions.insert(session, association);
        if let Some(notice) = old.and_then(|old| old.notice) {
            self.notices.remove(&notice);
        }
        Ok(SmPolicy {
            reference: SmPolicyRef {
                supi,
                session,
                number,
            },
            decision: self.decide(slice, subscribed),
            threshold: None,
            flows: self.flows.of(supi, session, slice).to_vec(),
        })
    }

    /// An SMF restarted, so its sessions of before are gone (TS 29.512 §4.2.2.16).
    fn forget_former_smf(&mut self, smf: NodeId, ctx: &mut Ctx<'_, Self>) {
        ctx.emit(|| Event::PeerRestarted(smf));
        let notices = &mut self.notices;
        self.associations.retain(|_, sessions| {
            sessions.retain(|_, known| {
                let stays = known.smf != smf;
                if let (false, Some(notice)) = (stays, known.notice) {
                    notices.remove(&notice);
                }
                stays
            });
            !sessions.is_empty()
        });
    }

    /// An SMF tells it about a session, which must still be there.
    fn check(&self, policy: SmPolicyRef) -> Result<(), Error> {
        let sessions = self.associations.get(&policy.supi);
        let known = sessions.and_then(|sessions| sessions.get(&policy.session));
        let known = known.filter(|known| known.number == policy.number);
        known.map(|_| ()).ok_or(Error::PolicyAssociationNotFound)
    }

    /// Takes a report of what a session used (TS 29.512 §4.2.4.10). It never asks an SMF to count, so
    /// it does not want to hear more.
    fn used(&self, policy: SmPolicyRef) -> Result<Counting, Error> {
        self.check(policy)?;
        Ok(Counting::default())
    }

    /// Forgets a session (TS 29.512 §4.2.5.2).
    fn delete(&mut self, policy: SmPolicyRef) -> Result<(), Error> {
        self.check(policy)?;
        self.forget(policy);
        Ok(())
    }

    fn forget(&mut self, policy: SmPolicyRef) {
        let Some(sessions) = self.associations.get_mut(&policy.supi) else {
            return;
        };
        let known = sessions.remove(&policy.session);
        if let Some(notice) = known.and_then(|known| known.notice) {
            self.notices.remove(&notice);
        }
        if sessions.is_empty() {
            self.associations.remove(&policy.supi);
        }
    }

    /// Does what the operator says.
    fn obey(&mut self, command: Command, ctx: &mut Ctx<'_, Self>) {
        let count = |notices: &Notices| u32::try_from(notices.len()).unwrap_or(u32::MAX);
        let (notices, event) = match command {
            Command::Change { slice, change } => {
                let before = self.changes.insert(slice, change).unwrap_or_default();
                let notices = self.change(slice, before, change);
                let event = Event::PolicyChanged {
                    slice,
                    change,
                    sessions: count(&notices),
                };
                (notices, event)
            }
            Command::Revert { slice } => {
                let before = self.changes.remove(&slice).unwrap_or_default();
                let notices = self.change(slice, before, Change::default());
                let sessions = count(&notices);
                (notices, Event::PolicyReverted { slice, sessions })
            }
            Command::LimitPhones(limit) => {
                let notices = self.limit_phones(limit);
                let phones = count(&notices);
                (notices, Event::PhonesLimited { limit, phones })
            }
            Command::EndLimit => {
                let notices = self.limit_phones(Limit::default());
                let phones = count(&notices);
                (notices, Event::LimitEnded { phones })
            }
            Command::SetFlows(flows) => {
                let before = self.flows.set(flows);
                let notices = self.notify(|flows, supi, session, known| {
                    before.differs(flows, supi, session, known.slice)
                });
                let sessions = count(&notices);
                (notices, Event::FlowsChanged { sessions })
            }
        };
        ctx.emit(|| event);
        for (to, notice) in notices {
            ctx.send(to, Message::Npcf(notice));
        }
    }

    /// What the SMFs have to know: what each open session of the slice may do now, if that is
    /// something else (TS 29.512 §4.2.3.2).
    fn change(&mut self, slice: Snssai, before: Change, after: Change) -> Notices {
        self.notify(|_, _, _, known| {
            let subscribed = known.subscribed;
            known.slice == slice && before.apply(subscribed) != after.apply(subscribed)
        })
    }

    /// Notices for the open sessions that a change concerns, with everything that they may do now.
    fn notify(
        &mut self,
        is_concerned: impl Fn(&FlowsOfPhones, Supi, PduSessionId, &Association) -> bool,
    ) -> Notices {
        let mut notices = Vec::new();
        for (&supi, sessions) in &mut self.associations {
            let numbers: Vec<_> = sessions.keys().copied().collect();
            for session in numbers {
                let Some(known) = sessions.get_mut(&session) else {
                    continue;
                };
                if !is_concerned(&self.flows, supi, session, known) {
                    continue;
                }
                let policy = SmPolicyRef {
                    supi,
                    session,
                    number: known.number,
                };
                let id = self.next_request;
                self.next_request += 1;
                if let Some(old) = known.notice.replace(id) {
                    self.notices.remove(&old);
                }
                self.notices.insert(id, policy);
                let change = self.changes.get(&known.slice).copied().unwrap_or_default();
                let operation = UpdateNotify {
                    policy,
                    context: known.context,
                    decision: change.apply(known.subscribed),
                    flows: self.flows.of(supi, session, known.slice).to_vec(),
                    counting: None,
                };
                let id = RequestId(id);
                let notice = npcf::Message::UpdateNotify(Request { id, operation });
                notices.push((known.smf, notice));
            }
        }
        notices
    }

    /// An SMF says whether it does what the PCF decided.
    fn notified(
        &mut self,
        from: NodeId,
        response: &ResponseTo<UpdateNotify>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let RequestId(id) = response.id;
        // The answers to earlier notices do not count any more.
        let Some(policy) = self.notices.get(&id).copied() else {
            return;
        };
        let sessions = self.associations.get_mut(&policy.supi);
        let known = sessions.and_then(|sessions| sessions.get_mut(&policy.session));
        let Some(known) = known.filter(|known| known.smf == from) else {
            return ctx.emit(|| Event::Ignored);
        };
        known.notice = None;
        self.notices.remove(&id);
        let Err(error) = response.result else {
            return;
        };
        if error == Error::ResourceContextNotFound {
            // The SMF has lost it, for example because it started again.
            self.forget(policy);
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
                if let Err(error) = &result {
                    ctx.emit(|| Event::Refused(*error));
                }
                npcf::Message::CreateSmPolicyResponse(request.respond(result))
            }
            npcf::Message::UpdateSmPolicy(request) => {
                let result = self.used(request.operation.policy);
                if let Err(error) = result {
                    ctx.emit(|| Event::Refused(error));
                }
                npcf::Message::UpdateSmPolicyResponse(request.respond(result))
            }
            npcf::Message::DeleteSmPolicy(request) => {
                let DeleteSmPolicy { policy, used: _ } = request.operation;
                let result = self.delete(policy);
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
                let result = self.delete_phone(request.operation);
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
            Input::Start => {}
            Input::Message { from, message } => match message {
                Message::Command(command) => self.obey(command, ctx),
                Message::Npcf(message) => self.receive(from, message, ctx),
            },
            Input::Timer(timer) => match timer {},
        }
    }
}
