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
//! # What a session may do
//!
//! What its subscription allows, unless the operator changed something for its slice. That counts
//! then, also if it is more. A change says only what is different, and one slice has at most one
//! change at a time.
//!
//! # When an SMF restarts
//!
//! The SMF has lost its sessions then. The PCF notices it when the SMF asks for the next policy,
//! which says when the SMF started, and forgets the older ones (TS 29.512 §4.2.2.16).
//!
//! # What it leaves out
//!
//! - It has no rules for single flows (PCC rules), so no flow has a guaranteed rate.
//! - It does not know subscribers, and has no UDR to ask.
//! - It decides nothing for the AMF, such as a limit for the whole phone (TS 29.507).
//! - An SMF that refuses a change is not asked again. The session stays as it is.
//! - It tells the SMF of a change once, and does not notice if that is lost (#625).

#![no_std]

extern crate alloc;

use alloc::{collections::BTreeMap, vec::Vec};
use core::{fmt, time::Duration};

use rusty_core_codec::{
    sbi::{
        Life, Peers, Request, RequestId, ResponseTo,
        npcf::{
            self, CreateSmPolicy, DeleteSmPolicy, Error, SessionRule, SmPolicy, SmPolicyRef,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
}

/// What the PCF and its peers send each other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// To the PCF, from whoever operates it.
    Command(Command),
    /// To or from an SMF.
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
                        },
                }
                | Command::Revert { slice: _ },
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
#[non_exhaustive]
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
    /// An SMF restarted, and does not have the sessions of its former life any more.
    PeerRestarted(NodeId),
    /// It refused a request.
    Refused(Error),
    /// It dropped a message that a PCF does not expect.
    Ignored,
}

/// The state of a PCF.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pcf {
    /// What the operator changed.
    changes: BTreeMap<Snssai, Change>,
    /// The sessions that it knows.
    associations: BTreeMap<Supi, SmallMap<PduSessionId, Association>>,
    /// Which session each notice was about that has no answer yet.
    notices: BTreeMap<u64, SmPolicyRef>,
    /// When the SMFs started that ask for policies.
    smfs: Peers,
    /// The number of the next session.
    next_association: u64,
    /// The number of the next request to an SMF.
    next_request: u64,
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
    /// When the SMF asked.
    originated: Duration,
    /// The last notice about it, if that has no answer yet.
    notice: Option<u64>,
}

impl Pcf {
    /// Creates a PCF that knows no session yet, and goes by the subscriptions.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of sessions that it knows.
    #[must_use]
    pub fn sessions(&self) -> usize {
        self.associations.values().map(SmallMap::len).sum()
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
        request: &CreateSmPolicy,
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
        } = request;
        match self.smfs.heard(from, recovery_time) {
            Life::Current => {}
            Life::New => self.forget_former_smf(from, ctx),
            Life::Former => return Err(Error::LateOverlappingRequest),
        }
        let sessions = self.associations.entry(supi).or_default();
        let known = sessions.get(&session);
        if known.is_some_and(|known| known.originated > originated) {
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
            originated,
            notice: None,
        };
        // A phone has only one session with this number, so an old one is gone.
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

    /// Forgets a session (TS 29.512 §4.2.5.2).
    fn delete(&mut self, policy: SmPolicyRef) -> Result<(), Error> {
        let sessions = self.associations.get(&policy.supi);
        let known = sessions.and_then(|sessions| sessions.get(&policy.session));
        let known = known.filter(|known| known.number == policy.number);
        known.ok_or(Error::PolicyAssociationNotFound)?;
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

    /// Does what the operator says, and tells the SMFs what each open session of the slice may do
    /// now, if that is something else (TS 29.512 §4.2.3.2).
    fn obey(&mut self, command: Command, ctx: &mut Ctx<'_, Self>) {
        let (Command::Change { slice, .. } | Command::Revert { slice }) = command;
        let before = self.changes.get(&slice).copied().unwrap_or_default();
        let after = match command {
            Command::Change { change, .. } => {
                self.changes.insert(slice, change);
                change
            }
            Command::Revert { .. } => {
                self.changes.remove(&slice);
                Change::default()
            }
        };
        let mut notices = Vec::new();
        for (&supi, sessions) in &mut self.associations {
            let numbers: Vec<_> = sessions.keys().copied().collect();
            for session in numbers {
                let Some(known) = sessions.get_mut(&session) else {
                    continue;
                };
                let decision = after.apply(known.subscribed);
                if known.slice != slice || decision == before.apply(known.subscribed) {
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
                let operation = UpdateNotify {
                    policy,
                    context: known.context,
                    decision,
                };
                let id = RequestId(id);
                notices.push((known.smf, Request { id, operation }));
            }
        }
        let sessions = u32::try_from(notices.len()).unwrap_or(u32::MAX);
        ctx.emit(|| match command {
            Command::Change { slice, change } => Event::PolicyChanged {
                slice,
                change,
                sessions,
            },
            Command::Revert { slice } => Event::PolicyReverted { slice, sessions },
        });
        for (smf, notice) in notices {
            ctx.send(smf, Message::Npcf(npcf::Message::UpdateNotify(notice)));
        }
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
                let result = self.create(from, &request.operation, ctx);
                if let Err(error) = result {
                    ctx.emit(|| Event::Refused(error));
                }
                npcf::Message::CreateSmPolicyResponse(request.respond(result))
            }
            npcf::Message::DeleteSmPolicy(request) => {
                let DeleteSmPolicy { policy } = request.operation;
                let result = self.delete(policy);
                if let Err(error) = result {
                    ctx.emit(|| Event::Refused(error));
                }
                npcf::Message::DeleteSmPolicyResponse(request.respond(result))
            }
            npcf::Message::UpdateNotifyResponse(response) => {
                return self.notified(from, &response, ctx);
            }
            npcf::Message::CreateSmPolicyResponse(_)
            | npcf::Message::UpdateNotify(_)
            | npcf::Message::DeleteSmPolicyResponse(_) => return ctx.emit(|| Event::Ignored),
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
