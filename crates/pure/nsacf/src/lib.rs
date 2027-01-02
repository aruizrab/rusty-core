//! Network Slice Admission Control Function (NSACF).
//!
//! [`Nsacf`] is the state machine. It counts the phones and the data sessions in slices that have a
//! limit, and says when one is full (TS 23.501 §5.15.11, TS 23.502 §4.2.11, TS 29.536 §5.2). The AMF
//! asks it before a phone gets a slice, and the SMF before it opens a session. Both say when one is gone.
//!
//! A phone or a session that counts already needs no more room, so asking twice does no harm. If an
//! AMF or an SMF restarted, all that it had counted does not count any more, once it is heard again.
//!
//! # What it leaves out
//!
//! - It never tells an AMF to ask only afterwards, so early admission control is always active (TS
//!   23.502 §4.2.11.3). The AMF asks before it accepts a phone, and no phone gets a slice only to lose it.
//! - It knows one kind of access, one area and one network (TS 23.501 §5.15.11.1 and §5.15.11.3).
//! - It does not report how full a slice is to other functions (§5.15.11.4).
//! - Nobody is exempt, because there are no emergencies and no priority services (§5.15.11.0).
//! - The limits do not change while it runs.
//! - After a restart it has forgotten who is there, and counts only who comes after that.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;
use core::fmt;

use rusty_core_codec::sbi::{
    AnsweredRequests, Arrival, Life, OwnOverload, Peers, RecoveryTime, Request, RequestId,
    nnsacf::{self, Change, Error, Refusal, UpdatePhones, UpdateSessions},
};
use rusty_core_node::{Ctx, HideKeys, Input, Node, NodeId};
use rusty_core_types::{PduSessionId, Snssai, Supi, collections::BTreeMap};
use serde::{Deserialize, Serialize};

/// What an operator decides about an NSACF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The slices with a limit, each once.
    pub slices: Vec<(Snssai, Limits)>,
}

/// How many may use a slice at the same time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// Phones that are registered there. Any number if absent.
    pub phones: Option<u32>,
    /// Data sessions. Any number if absent.
    pub sessions: Option<u32>,
}

/// What the NSACF and its peers send each other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// To or from an AMF or an SMF.
    Nnsacf(nnsacf::Message),
}

impl HideKeys for Message {
    /// None of them carries a key.
    fn without_keys(&self) -> Self {
        match self {
            Self::Nnsacf(message) => Self::Nnsacf(message.without_keys()),
        }
    }
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nnsacf(message) => message.fmt(f),
        }
    }
}

/// The NSACF sets no timers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {}

/// Who counts in a slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Member {
    /// The phone.
    pub supi: Supi,
    /// Its data session, or `None` for the phone itself.
    pub session: Option<PduSessionId>,
}

/// What the NSACF reports about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// A phone or a session came into a slice.
    Admitted {
        /// The slice.
        slice: Snssai,
        /// Who came.
        member: Member,
        /// How many of its kind are there now.
        count: usize,
    },
    /// A slice had no room for a phone or a session.
    Full {
        /// The slice.
        slice: Snssai,
        /// Who wanted in.
        member: Member,
        /// How many of its kind are there.
        count: usize,
    },
    /// A phone or a session left a slice.
    Left {
        /// The slice.
        slice: Snssai,
        /// Who left.
        member: Member,
        /// How many of its kind are there now.
        count: usize,
    },
    /// An AMF or an SMF restarted, and what it had counts no more.
    PeerRestarted(NodeId),
    /// It dropped a message that an NSACF does not expect.
    Ignored,
}

/// The state of an NSACF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nsacf {
    slices: Vec<Slice>,
    /// The phones and sessions in each slice, and those that left before they came, because the later
    /// request overtook the earlier one.
    members: BTreeMap<(Snssai, Member), Known>,
    peers: Peers,
    /// A copy of an old request must not undo a newer one.
    answered: AnsweredRequests<Answer>,
    /// What it tells others while it gets more messages than it can handle.
    overload: OwnOverload,
}

/// A slice with a limit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Slice {
    id: Snssai,
    limits: Limits,
    /// How many there are, so that nobody has to count them.
    phones: usize,
    sessions: usize,
}

/// What the NSACF knows of a member of a slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Known {
    is_there: bool,
    /// The last request that said so.
    said: Said,
}

/// Who said something about a member, and with which request. A higher number is a later one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Said {
    by: NodeId,
    request: RequestId,
}

impl Said {
    /// Whether the same peer said this after `other`.
    fn is_after(self, other: Self) -> bool {
        self.by == other.by && self.request > other.request
    }
}

/// What came of a request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Answer {
    Phones(Result<Vec<(Snssai, Refusal)>, Error>),
    Session(Result<Option<Refusal>, Error>),
}

impl Slice {
    /// How many of this kind there are, and the most that can be.
    const fn of_kind(&mut self, member: Member) -> (&mut usize, Option<u32>) {
        match member.session {
            Some(_) => (&mut self.sessions, self.limits.sessions),
            None => (&mut self.phones, self.limits.phones),
        }
    }
}

impl Nsacf {
    /// Creates an NSACF.
    #[must_use]
    pub fn new(config: Config) -> Self {
        let slices = config.slices.into_iter().map(|(id, limits)| Slice {
            id,
            limits,
            phones: 0,
            sessions: 0,
        });
        Self {
            slices: slices.collect(),
            members: BTreeMap::new(),
            peers: Peers::default(),
            answered: AnsweredRequests::default(),
            overload: OwnOverload::new(None),
        }
    }

    /// What it adds to its answers while it gets more messages than it can handle (TS 29.500 §6.4.3). Whoever runs it
    /// says whether it does, because it cannot know that by itself. Usually it says nothing.
    #[must_use]
    pub const fn overload(&mut self) -> &mut OwnOverload {
        &mut self.overload
    }

    /// How many phones and how many data sessions count in a slice.
    #[must_use]
    pub fn count(&self, slice: Snssai) -> (usize, usize) {
        let slice = self.slices.iter().find(|it| it.id == slice);
        slice.map_or((0, 0), |it| (it.phones, it.sessions))
    }

    /// Lets somebody into this slice or out of it. Returns whether there was room, or `None` if the slice has
    /// no limit.
    fn change(
        &mut self,
        (slice, change): (Snssai, Change),
        (member, said): (Member, Said),
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<bool> {
        let of_slice = self.slices.iter_mut().find(|it| it.id == slice)?;
        let (count, most) = of_slice.of_kind(member);
        let known = self.members.get(&(slice, member)).copied();
        let was_there = known.is_some_and(|known| known.is_there);
        let is_old = known.is_some_and(|known| known.said.is_after(said));
        let is_there = match change {
            Change::Enter if is_old => {
                // It left meanwhile, or is there because of a later request.
                if !was_there {
                    self.members.remove(&(slice, member));
                }
                return Some(true);
            }
            Change::Enter => {
                let is_full =
                    most.is_some_and(|most| usize::try_from(most).is_ok_and(|most| *count >= most));
                if is_full && !was_there {
                    self.members.remove(&(slice, member));
                    let count = *count;
                    ctx.emit(|| Event::Full {
                        slice,
                        member,
                        count,
                    });
                    return Some(false);
                }
                true
            }
            // Another one may count it now, to which the phone went. Or it is back already.
            Change::Leave if was_there && !known.is_some_and(|known| said.is_after(known.said)) => {
                return Some(true);
            }
            Change::Leave => false,
        };
        if was_there && !is_there {
            self.members.remove(&(slice, member));
            *count -= 1;
            let count = *count;
            ctx.emit(|| Event::Left {
                slice,
                member,
                count,
            });
            return Some(true);
        }
        self.members
            .insert((slice, member), Known { is_there, said });
        if is_there && !was_there {
            *count += 1;
            let count = *count;
            ctx.emit(|| Event::Admitted {
                slice,
                member,
                count,
            });
        }
        Some(true)
    }

    /// Lets all go that this one counted.
    fn forget(&mut self, by: NodeId, ctx: &mut Ctx<'_, Self>) {
        let slices = &mut self.slices;
        self.members.retain(|&(slice, member), known| {
            if known.said.by != by {
                return true;
            }
            let of_slice = slices.iter_mut().find(|it| it.id == slice);
            if let Some(of_slice) = of_slice.filter(|_| known.is_there) {
                let (count, _) = of_slice.of_kind(member);
                *count -= 1;
                let count = *count;
                ctx.emit(|| Event::Left {
                    slice,
                    member,
                    count,
                });
            }
            false
        });
    }

    /// Notices if a peer restarted.
    fn hear(
        &mut self,
        from: NodeId,
        started: RecoveryTime,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), Error> {
        match self.peers.heard(from, started) {
            Life::Current => Ok(()),
            Life::New => {
                ctx.emit(|| Event::PeerRestarted(from));
                self.forget(from, ctx);
                Ok(())
            }
            Life::Former => Err(Error::SystemFailure),
        }
    }

    /// TS 29.536 §5.2.2.2.2.
    fn update_phones(
        &mut self,
        said: Said,
        update: &UpdatePhones,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Vec<(Snssai, Refusal)>, Error> {
        self.hear(said.by, update.recovery_time, ctx)?;
        let member = Member {
            supi: update.supi,
            session: None,
        };
        let mut refused = Vec::new();
        for &(slice, change) in &update.slices {
            match self.change((slice, change), (member, said), ctx) {
                Some(true) => {}
                Some(false) => refused.push((slice, Refusal::TooManyPhones)),
                None => refused.push((slice, Refusal::UnknownSlice)),
            }
        }
        Ok(refused)
    }

    /// TS 29.536 §5.2.2.4.2.
    fn update_sessions(
        &mut self,
        said: Said,
        update: &UpdateSessions,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Option<Refusal>, Error> {
        self.hear(said.by, update.recovery_time, ctx)?;
        let member = Member {
            supi: update.supi,
            session: Some(update.session),
        };
        Ok(
            match self.change((update.slice, update.change), (member, said), ctx) {
                Some(true) => None,
                Some(false) => Some(Refusal::TooManySessions),
                None => Some(Refusal::UnknownSlice),
            },
        )
    }

    /// Carries out a request, or finds the answer that it had already.
    fn answer(
        &mut self,
        from: NodeId,
        request: &nnsacf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<nnsacf::Message> {
        let id = match request {
            nnsacf::Message::UpdatePhones(request) => request.id,
            nnsacf::Message::UpdateSessions(request) => request.id,
            nnsacf::Message::UpdatePhonesResponse(_)
            | nnsacf::Message::UpdateSessionsResponse(_) => {
                ctx.emit(|| Event::Ignored);
                return None;
            }
        };
        let known = match self.answered.receive(from, id, ctx.now()) {
            Arrival::Answered(answer) => Some(answer),
            Arrival::New | Arrival::Open => None,
        };
        let said = Said {
            by: from,
            request: id,
        };
        let answer = known.or_else(|| {
            let answer = match request {
                nnsacf::Message::UpdatePhones(Request { operation, .. }) => {
                    Answer::Phones(self.update_phones(said, operation, ctx))
                }
                nnsacf::Message::UpdateSessions(Request { operation, .. }) => {
                    Answer::Session(self.update_sessions(said, operation, ctx))
                }
                nnsacf::Message::UpdatePhonesResponse(_)
                | nnsacf::Message::UpdateSessionsResponse(_) => return None,
            };
            self.answered.answer(from, id, answer.clone());
            Some(answer)
        });
        Some(match (request, answer?) {
            (nnsacf::Message::UpdatePhones(request), Answer::Phones(result)) => {
                nnsacf::Message::UpdatePhonesResponse(request.respond(result))
            }
            (nnsacf::Message::UpdateSessions(request), Answer::Session(result)) => {
                nnsacf::Message::UpdateSessionsResponse(request.respond(result))
            }
            // Nobody uses a number for both.
            _ => return None,
        })
    }
}

impl Node for Nsacf {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match input {
            Input::Start => {}
            Input::Message {
                from,
                message: Message::Nnsacf(request),
            } => {
                if let Some(answer) = self.answer(from, &request, ctx) {
                    let answer = answer.telling(self.overload.tell(ctx.now()));
                    ctx.send(from, Message::Nnsacf(answer));
                }
            }
            Input::Timer(timer) => match timer {},
        }
    }
}
