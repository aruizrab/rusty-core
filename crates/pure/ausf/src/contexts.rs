use alloc::collections::BTreeMap;

use rusty_core_codec::sbi::{RequestId, nausf::AuthCtxId};
use rusty_core_crypto::key::{KSeaf, ResStar, exposed};
use rusty_core_node::{NodeId, TimerId};
use rusty_core_types::{ServingNetworkName, Supi};
use serde::{Deserialize, Serialize};

use crate::eap::Conversation;

/// An authentication that waits for the answer of the phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Context {
    /// Who asked for it, and with which request.
    pub asked_by: (NodeId, RequestId),
    pub supi: Supi,
    pub serving_network: ServingNetworkName,
    /// Whether the AMF knows only the SUCI, so that it must learn the SUPI.
    pub reveal_supi: bool,
    /// What the phone has to answer.
    pub expected: Expected,
    /// What the AMF gets for it.
    #[serde(with = "exposed")]
    pub k_seaf: KSeaf,
    /// Ends the authentication if nobody confirms it.
    pub timer: TimerId,
}

/// What decides whether a phone is genuine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Expected {
    /// With 5G-AKA: this answer.
    ResStar(#[serde(with = "exposed")] ResStar),
    /// With EAP-AKA': the course of a conversation.
    Eap(Conversation),
}

impl Context {
    /// Whether the phone is known not to be genuine, and only has to confirm that it was told.
    pub(crate) const fn has_failed(&self) -> bool {
        match &self.expected {
            Expected::Eap(conversation) => conversation.has_failed(),
            Expected::ResStar(_) => false,
        }
    }

    /// The conversation, if the method is EAP-AKA'.
    pub(crate) const fn conversation(&mut self) -> Option<&mut Conversation> {
        match &mut self.expected {
            Expected::Eap(conversation) => Some(conversation),
            Expected::ResStar(_) => None,
        }
    }
}

/// All authentications under way, at most one for each phone and serving network
/// (TS 29.509 §5.2.2.2.2).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Contexts {
    by_id: BTreeMap<AuthCtxId, Context>,
    by_phone: BTreeMap<Supi, BTreeMap<ServingNetworkName, AuthCtxId>>,
}

impl Contexts {
    pub(crate) fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Adds an authentication under a new identifier, and returns the one that it
    /// replaces.
    pub(crate) fn insert(
        &mut self,
        id: AuthCtxId,
        context: Context,
    ) -> Option<(AuthCtxId, Context)> {
        let of_phone = self.by_phone.entry(context.supi).or_default();
        let old = of_phone.insert(context.serving_network, id);
        self.by_id.insert(id, context);
        old.and_then(|id| Some((id, self.by_id.remove(&id)?)))
    }

    /// Whether an AMF asked for the authentication of this phone with a later request than this one.
    /// The numbers of different AMFs say nothing about their order.
    pub(crate) fn has_newer(
        &self,
        supi: Supi,
        network: ServingNetworkName,
        (amf, request): (NodeId, RequestId),
    ) -> bool {
        let id = (self.by_phone.get(&supi)).and_then(|of_phone| of_phone.get(&network));
        let context = id.and_then(|id| self.by_id.get(id));
        context.is_some_and(|it| it.asked_by.0 == amf && it.asked_by.1 > request)
    }

    pub(crate) fn get_mut(&mut self, id: AuthCtxId) -> Option<&mut Context> {
        self.by_id.get_mut(&id)
    }

    pub(crate) fn remove(&mut self, id: AuthCtxId) -> Option<Context> {
        let context = self.by_id.remove(&id)?;
        if let Some(of_phone) = self.by_phone.get_mut(&context.supi) {
            of_phone.remove(&context.serving_network);
            if of_phone.is_empty() {
                self.by_phone.remove(&context.supi);
            }
        }
        Some(context)
    }
}
