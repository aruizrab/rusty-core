//! Which SMF serves which session.

use alloc::vec::Vec;

use rusty_core_codec::sbi::{
    AnsweredRequests, RequestId,
    namf::{self, Transferred},
    nsmf::{self, SmContextRef},
};
use rusty_core_node::{NodeId, TimerId};
use rusty_core_types::{
    PduSessionId, SmallMap, Snssai, Supi,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

/// Names a session at the SMF that serves it. A phone can use a number again for another
/// session, but this stays unique.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Owner {
    pub smf: NodeId,
    pub context: SmContextRef,
}

/// What the AMF knows about a session of a phone, the "PDU session routing context" of
/// TS 24.501 §5.4.5.2.3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Route {
    pub smf: NodeId,
    pub slice: Snssai,
    pub state: State,
    /// The latest message that the SMF sent for the session.
    pub last_transfer: Option<RequestId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum State {
    /// The SMF was asked for a context, with this question.
    Asked(RequestId),
    /// The SMF has one. This does not say that the session was accepted.
    Known(SmContextRef),
}

impl Route {
    /// `None` until the SMF has named its context.
    pub(crate) const fn owner(&self) -> Option<Owner> {
        match self.state {
            State::Asked(_) => None,
            State::Known(context) => Some(Owner {
                smf: self.smf,
                context,
            }),
        }
    }
}

/// What an SMF was asked, and has not answered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Question {
    pub smf: NodeId,
    pub topic: Topic,
    /// The whole request, to repeat it.
    pub message: nsmf::Message,
    /// Goes off when it has to be repeated.
    pub timer: TimerId,
    pub expiries: u8,
    /// Whether the SMF has answered a later question about the same session.
    pub is_outdated: bool,
}

impl Question {
    /// `None` if it is not about a session that the SMF has.
    const fn owner(&self) -> Option<Owner> {
        match self.topic {
            Topic::Update(_, _, context) => Some(Owner {
                smf: self.smf,
                context,
            }),
            Topic::Creation(..) | Topic::Release => None,
        }
    }
}

/// What a question to an SMF is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Topic {
    /// It was asked for a new context.
    Creation(Supi, PduSessionId),
    /// Something about a session that it has a context for.
    Update(Supi, PduSessionId, SmContextRef),
    /// The end of a session that the AMF has forgotten.
    Release,
}

/// The sessions of all phones. They outlast the connection of their phone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Sessions {
    routes: BTreeMap<Supi, SmallMap<PduSessionId, Route>>,
    /// The gNBs that could not set a session up when the SMF or the phone last wanted that. Few sessions
    /// have one, so it takes no memory for the others.
    failed_at: BTreeMap<Supi, SmallMap<PduSessionId, NodeId>>,
    questions: BTreeMap<RequestId, Question>,
    /// Those about sessions of an SMF that had to be repeated, and are not outdated.
    repeated: BTreeSet<(Owner, RequestId)>,
    /// Contexts that are gone already, although the SMF has not named them yet, by the question that
    /// it may answer with one of them.
    pub(crate) gone: BTreeMap<RequestId, Vec<SmContextRef>>,
    /// The contexts that answered the questions of late, to recognize copies of the answers without a
    /// look at the sessions of all phones.
    pub(crate) created: AnsweredRequests<SmContextRef>,
    /// What SMFs had for phones and gNBs, and what became of it.
    pub(crate) transfers: AnsweredRequests<Result<Transferred, namf::Error>>,
}

impl Sessions {
    pub(crate) fn route(&self, supi: Supi, session: PduSessionId) -> Option<Route> {
        self.routes.get(&supi)?.get(&session).copied()
    }

    /// Replaces the one that the phone had under the same number.
    pub(crate) fn insert(&mut self, supi: Supi, session: PduSessionId, route: Route) {
        self.was_set_up(supi, session, None);
        self.routes.entry(supi).or_default().insert(session, route);
    }

    pub(crate) fn remove(&mut self, supi: Supi, session: PduSessionId) -> Option<Route> {
        self.was_set_up(supi, session, None);
        let of_phone = self.routes.get_mut(&supi)?;
        let route = of_phone.remove(&session);
        if of_phone.is_empty() {
            self.routes.remove(&supi);
        }
        route
    }

    /// The sessions of a phone.
    pub(crate) fn of(&self, supi: Supi) -> Vec<PduSessionId> {
        let of_phone = self.routes.get(&supi);
        of_phone.map_or_else(Vec::new, |of_phone| of_phone.keys().copied().collect())
    }

    /// Whether the phone still has this session, and not another one with the same number.
    pub(crate) fn is_current(&self, supi: Supi, session: PduSessionId, owner: Owner) -> bool {
        let route = self.route(supi, session);
        route.and_then(|route| route.owner()) == Some(owner)
    }

    /// Finds the session that an SMF has something for. This is then the latest that the SMF sent
    /// for it.
    ///
    /// # Errors
    ///
    /// If the phone does not have this session. If another SMF serves the one that has its number
    /// now, the phone has begun anew (TS 29.518 §5.2.2.3.1.2). Also if a later message overtook
    /// this one, which would undo what that did.
    pub(crate) fn next_transfer(
        &mut self,
        owner: Owner,
        supi: Supi,
        session: PduSessionId,
        id: RequestId,
    ) -> Result<Owner, namf::Error> {
        let of_phone = self.routes.get_mut(&supi);
        let route = of_phone.and_then(|of_phone| of_phone.get_mut(&session));
        let route = route.ok_or(namf::Error::ContextNotFound)?;
        if route.smf != owner.smf {
            return Err(namf::Error::InvalidSmContext);
        }
        if route.owner() != Some(owner) {
            return Err(namf::Error::ContextNotFound);
        }
        if route.last_transfer > Some(id) {
            return Err(namf::Error::TimedOutRequest);
        }
        route.last_transfer = Some(id);
        Ok(owner)
    }

    /// Remembers how the gNB of the phone did with the setup of a session.
    pub(crate) fn was_set_up(
        &mut self,
        supi: Supi,
        session: PduSessionId,
        failed_at: Option<NodeId>,
    ) {
        if let Some(gnb) = failed_at.filter(|_| self.route(supi, session).is_some()) {
            self.failed_at.entry(supi).or_default().insert(session, gnb);
        } else if let Some(of_phone) = self.failed_at.get_mut(&supi) {
            of_phone.remove(&session);
            if of_phone.is_empty() {
                self.failed_at.remove(&supi);
            }
        }
    }

    /// The sessions that another gNB than this could not set up.
    pub(crate) fn failed_elsewhere(&self, supi: Supi, gnb: NodeId) -> Vec<(PduSessionId, Owner)> {
        let of_phone = self.failed_at.get(&supi).into_iter();
        let failed = of_phone
            .flat_map(SmallMap::iter)
            .filter(|&(_, &failed_at)| failed_at != gnb);
        failed
            .filter_map(|(&session, _)| Some((session, self.route(supi, session)?.owner()?)))
            .collect()
    }

    /// Whether any phone has this session.
    pub(crate) fn has(&self, owner: Owner) -> bool {
        let mut routes = self.routes.values().flat_map(SmallMap::values);
        routes.any(|route| route.owner() == Some(owner))
    }

    /// The sessions that this SMF has a context for.
    pub(crate) fn known_to(&self, smf: NodeId) -> Vec<(Supi, PduSessionId)> {
        let of_smf = self.known().filter(|(supi, session)| {
            let route = self.route(*supi, *session);
            route.is_some_and(|route| route.smf == smf)
        });
        of_smf.collect()
    }

    /// Those that any SMF has a context for, with their slice and what this SMF calls them.
    pub(crate) fn contexts(
        &self,
    ) -> impl Iterator<Item = (Supi, PduSessionId, Snssai, NodeId, SmContextRef)> {
        self.routes.iter().flat_map(|(&supi, of_phone)| {
            of_phone.iter().filter_map(move |(&session, route)| {
                let Owner { smf, context } = route.owner()?;
                Some((supi, session, route.slice, smf, context))
            })
        })
    }

    /// Those that any SMF has a context for.
    pub(crate) fn known(&self) -> impl Iterator<Item = (Supi, PduSessionId)> {
        self.routes.iter().flat_map(|(supi, of_phone)| {
            let known = of_phone.iter().filter(|(_, route)| route.owner().is_some());
            known.map(|(session, _)| (*supi, *session))
        })
    }

    /// The questions about sessions that this SMF has not answered yet.
    pub(crate) fn open_updates(&self, smf: NodeId) -> Vec<RequestId> {
        let open = self.questions.iter();
        let open =
            open.filter(|(_, asked)| asked.smf == smf && matches!(asked.topic, Topic::Update(..)));
        open.map(|(id, _)| *id).collect()
    }

    pub(crate) fn asked(&mut self, id: RequestId, question: Question) {
        self.questions.insert(id, question);
    }

    /// A question that an SMF has not answered yet.
    pub(crate) fn question(&mut self, id: RequestId) -> Option<&mut Question> {
        self.questions.get_mut(&id)
    }

    /// The SMF did not answer this question in time.
    pub(crate) fn was_repeated(&mut self, id: RequestId) {
        let question = self.questions.get(&id).filter(|asked| !asked.is_outdated);
        let owner = question.and_then(Question::owner);
        self.repeated.extend(owner.map(|owner| (owner, id)));
    }

    /// What this SMF answers. Each question has one answer.
    pub(crate) fn answered(&mut self, smf: NodeId, id: RequestId) -> Option<Question> {
        self.questions.get(&id).filter(|asked| asked.smf == smf)?;
        let answered = self.questions.remove(&id)?;
        if let Some(owner) = answered.owner()
            && !self.repeated.is_empty()
        {
            self.repeated.remove(&(owner, id));
            let earlier = self.repeated.range(..(owner, id)).rev();
            let earlier = earlier.take_while(|(of, _)| *of == owner).copied();
            for earlier in earlier.collect::<Vec<_>>() {
                self.repeated.remove(&earlier);
                if let Some(question) = self.questions.get_mut(&earlier.1) {
                    question.is_outdated = true;
                }
            }
        }
        Some(answered)
    }
}
