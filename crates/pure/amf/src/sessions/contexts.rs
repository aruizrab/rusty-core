//! Which SMF serves which session.

use alloc::{collections::BTreeMap, vec::Vec};

use rusty_core_codec::sbi::{
    AnsweredRequests, RequestId,
    namf::{self, Transferred},
    nsmf::SmContextRef,
};
use rusty_core_node::NodeId;
use rusty_core_types::{PduSessionId, SmallMap, Snssai, Supi};
use serde::{Deserialize, Serialize};

/// Names a session at the SMF that serves it. A phone can use a number again for another
/// session, but this stays unique.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

/// What an SMF was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Question {
    pub smf: NodeId,
    /// `None` if the SMF was asked for a new context.
    pub context: Option<SmContextRef>,
    pub supi: Supi,
    pub session: PduSessionId,
}

/// The sessions of all phones. They outlast the connection of their phone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Sessions {
    routes: BTreeMap<Supi, SmallMap<PduSessionId, Route>>,
    questions: BTreeMap<RequestId, Question>,
    /// Contexts that are gone already, although the SMF has not named them yet, by the question that
    /// it may answer with one of them.
    pub(crate) gone: BTreeMap<RequestId, Vec<SmContextRef>>,
    /// What SMFs had for phones and gNBs, and what became of it.
    pub(crate) transfers: AnsweredRequests<Result<Transferred, namf::Error>>,
}

impl Sessions {
    pub(crate) fn route(&self, supi: Supi, session: PduSessionId) -> Option<Route> {
        self.routes.get(&supi)?.get(&session).copied()
    }

    /// Replaces the one that the phone had under the same number.
    pub(crate) fn insert(&mut self, supi: Supi, session: PduSessionId, route: Route) {
        self.routes.entry(supi).or_default().insert(session, route);
    }

    pub(crate) fn remove(&mut self, supi: Supi, session: PduSessionId) -> Option<Route> {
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
        let open = open.filter(|(_, asked)| asked.smf == smf && asked.context.is_some());
        open.map(|(id, _)| *id).collect()
    }

    pub(crate) fn asked(&mut self, id: RequestId, question: Question) {
        self.questions.insert(id, question);
    }

    /// What this SMF answers. Each question has one answer.
    pub(crate) fn answered(&mut self, smf: NodeId, id: RequestId) -> Option<Question> {
        self.questions.get(&id).filter(|asked| asked.smf == smf)?;
        self.questions.remove(&id)
    }
}
