//! Sets up a session that passes several UPFs (TS 23.501 §4.2.7, N9), from the one at the data network
//! to the one at the gNB, because each has to know the tunnel of the next one to send there.

use alloc::vec::Vec;
use core::net::Ipv4Addr;

use rusty_core_codec::{
    nas::sm::SmCause,
    pfcp::{CreatedPdr, Seid, Tunnel},
    sbi::nsmf::SmContextRef,
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::collections::BTreeMap;
use serde::{Deserialize, Serialize};

use super::{DataSession, Stage, UserPlane};
use crate::{
    NotSent, Smf,
    rules::{self, PlaneChange},
};

/// The UPFs of a session behind the one at the gNB.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Chain {
    /// What the session has in them, beginning at the data network.
    behind: Vec<Seid>,
    /// Where packets from the phone arrive at the data network.
    tunnel: Option<Tunnel>,
    /// The UPFs that still have to be asked. The last one is the next.
    missing: Vec<NodeId>,
    /// How many still have to say that they send packets for the phone to the next one.
    connecting: usize,
}

impl Chain {
    /// `between` has the UPFs before the one at the data network, beginning there.
    pub(super) fn new(mut between: Vec<NodeId>) -> Self {
        between.reverse();
        Self {
            behind: Vec::with_capacity(between.len()),
            tunnel: None,
            missing: between,
            connecting: 0,
        }
    }
}

impl DataSession {
    /// What the session has in the UPF at the data network, which keeps the limits.
    pub(super) fn anchor(&self) -> Option<Seid> {
        let chain = self.chain.as_deref();
        let behind = chain.and_then(|chain| chain.behind.first().copied());
        behind.or(self.user_plane)
    }

    /// Where the UPF at the data network gets packets from the phone.
    pub(super) fn tunnel_to_anchor(&self) -> Option<Tunnel> {
        let Some(chain) = self.chain.as_deref() else {
            return self.for_gnb.as_ref().and_then(rules::tunnel_of);
        };
        chain.tunnel
    }

    /// All that it has in UPFs, that at the gNB first.
    pub(super) fn planes(&self) -> impl Iterator<Item = Seid> + use<'_> {
        let behind = self.chain.iter().flat_map(|chain| &chain.behind);
        self.user_plane.into_iter().chain(behind.rev().copied())
    }

    /// The address of the phone.
    pub(super) fn address_in(&self, planes: &BTreeMap<Seid, UserPlane>) -> Option<Ipv4Addr> {
        planes.get(&self.anchor()?)?.address
    }

    /// All that the session has in UPFs. Nothing is left of it here.
    pub(super) fn take_planes(&mut self) -> impl Iterator<Item = Seid> + use<> {
        let behind = self.chain.take().map(|chain| chain.behind);
        let first = self.user_plane.take();
        first.into_iter().chain(behind.unwrap_or_default())
    }
}

impl Smf {
    /// A UPF is ready, so the next one before it can be asked, or the session is complete
    /// (TS 29.244 §5.2.1).
    pub(super) fn chain_goes_on(
        &mut self,
        id: SmContextRef,
        created: &[CreatedPdr],
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        let (Some(seid), Some(chain)) = (session.user_plane, session.chain.as_deref_mut()) else {
            return self.user_plane_created(id, created, ctx);
        };
        let earlier = chain.behind.last().copied();
        let next = chain.missing.pop();
        if chain.tunnel.is_none() {
            let tunnel = rules::uplink_tunnel(created);
            chain.tunnel = tunnel.and_then(rules::tunnel_to_upf);
        }
        if let Some(earlier) = earlier {
            chain.connecting += 1;
            let is_asked = rules::tunnel_between(created).is_some_and(|tunnel| {
                let change = PlaneChange::TowardsUpf(tunnel);
                self.change_plane(earlier, change, ctx).is_ok()
            });
            if !is_asked {
                return self.user_plane_failed(id, SmCause::NetworkFailure, ctx);
            }
        }
        let Some(next) = next else {
            return self.user_plane_created(id, created, ctx);
        };
        let rules = rules::uplink_tunnel(created).and_then(rules::between);
        let asked = rules
            .ok_or(NotSent::UnknownSession)
            .and_then(|rules| self.establish(next, rules, ctx));
        let new = match asked {
            Ok(new) => new,
            // It restarted or fell silent since the way was chosen.
            Err(NotSent::NotAssociated) if self.try_again(id, ctx) => return,
            Err(_) => return self.user_plane_failed(id, SmCause::InsufficientResources, ctx),
        };
        let plane = self.data_sessions.user_planes.get(&seid);
        if let Some(UserPlane {
            supi,
            session,
            slice,
            dnn,
            ..
        }) = plane.cloned()
        {
            let plane = UserPlane {
                context: Some(id),
                supi,
                session,
                slice,
                dnn,
                address: None,
            };
            self.data_sessions.user_planes.insert(new, plane);
        }
        if let Some(session) = self.data_sessions.contexts.get_mut(&id)
            && let Some(chain) = session.chain.as_deref_mut()
        {
            chain.behind.push(seid);
            session.user_plane = Some(new);
        }
    }

    /// Whether some UPF does not yet send packets for the phone to the next one.
    pub(super) fn chain_is_open(&self, id: SmContextRef) -> bool {
        let session = self.data_sessions.contexts.get(&id);
        let chain = session.and_then(|session| session.chain.as_deref());
        chain.is_some_and(|chain| chain.connecting > 0)
    }

    /// Whether this is about a UPF behind the first one. Then it is dealt with.
    pub(super) fn chain_modified(
        &mut self,
        id: SmContextRef,
        seid: Seid,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return false;
        };
        if session.user_plane == Some(seid) {
            return false;
        }
        if matches!(session.stage, Stage::Active) {
            // The phone hears of other flows only after the UPF at the data network.
            self.upf_is_ready(id, ctx);
            return true;
        }
        if let (Stage::Creating { .. }, Some(chain)) =
            (&session.stage, session.chain.as_deref_mut())
        {
            chain.connecting = chain.connecting.saturating_sub(1);
            if session.for_gnb.is_some() {
                self.offer_once_connected(id, ctx);
            }
        }
        true
    }
}
