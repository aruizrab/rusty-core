//! Sets up a session that passes several UPFs (TS 23.501 §4.2.7, N9), from the one at the data network
//! to the one at the gNB, because each has to know the tunnel of the next one to send there.

use alloc::{collections::BTreeMap, vec::Vec};
use core::net::Ipv4Addr;

use rusty_core_codec::{
    nas::sm::SmCause,
    ngap::Tunnel,
    pfcp::{CreatedPdr, Seid},
    sbi::nsmf::SmContextRef,
};
use rusty_core_node::{Ctx, NodeId};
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
    behind: Vec<Behind>,
    /// The UPFs that still have to be asked. The last one is the next.
    missing: Vec<NodeId>,
    /// How many still have to say that they send packets for the phone to the next one.
    connecting: usize,
}

/// What a session has in one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Behind {
    seid: Seid,
    /// The tunnel to it for packets of the phone.
    uplink: Tunnel,
}

impl Chain {
    /// What the session has in the UPFs between the first and the last, with the tunnels to them.
    pub(super) fn between(&self) -> impl Iterator<Item = (Seid, Tunnel)> {
        let between = self.behind.iter().skip(1);
        between.map(|upf| (upf.seid, upf.uplink))
    }

    /// `between` has the UPFs before the one at the data network, beginning there.
    pub(super) fn new(mut between: Vec<NodeId>) -> Self {
        between.reverse();
        Self {
            behind: Vec::with_capacity(between.len()),
            missing: between,
            connecting: 0,
        }
    }
}

impl DataSession {
    /// What the session has in the UPF at the data network, which keeps the limits.
    pub(super) fn anchor(&self) -> Option<Seid> {
        let chain = self.chain.as_deref();
        let behind = chain.and_then(|chain| Some(chain.behind.first()?.seid));
        behind.or(self.user_plane)
    }

    /// All that it has in UPFs, that at the gNB first.
    pub(super) fn planes(&self) -> impl Iterator<Item = Seid> + use<'_> {
        let behind = self.chain.iter().flat_map(|chain| &chain.behind);
        self.user_plane
            .into_iter()
            .chain(behind.rev().map(|upf| upf.seid))
    }

    /// The address of the phone.
    pub(super) fn address_in(&self, planes: &BTreeMap<Seid, UserPlane>) -> Option<Ipv4Addr> {
        planes.get(&self.anchor()?)?.address
    }

    /// All that the session has in UPFs. Nothing is left of it here.
    pub(super) fn take_planes(&mut self) -> impl Iterator<Item = Seid> + use<> {
        let behind = self.chain.take().map(|chain| chain.behind);
        let behind = behind.into_iter().flatten().map(|upf| upf.seid);
        let first = self.user_plane.take();
        first.into_iter().chain(behind)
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
        let earlier = chain.behind.last().map(|upf| upf.seid);
        let next = chain.missing.pop();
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
        let uplink = rules::uplink_tunnel(created);
        let rules = uplink.and_then(|uplink| Some((uplink, rules::between(uplink)?)));
        let asked = rules
            .ok_or(NotSent::UnknownSession)
            .and_then(|(uplink, rules)| Ok((uplink, self.establish(next, rules, ctx)?)));
        let (uplink, new) = match asked {
            Ok(asked) => asked,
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
            chain.behind.push(Behind { seid, uplink });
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
        // Later, only its limits change, and nothing waits for that.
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
