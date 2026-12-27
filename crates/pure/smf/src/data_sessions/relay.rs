//! A tunnel through the UPF for the packets that a phone left behind at its old gNB, if that one
//! does not reach the new one (TS 23.502 §4.9.1.3.2, step 11, indirect forwarding).
//!
//! The UPF takes one change of a session at a time, so what a session needs next can have to wait
//! for this tunnel.

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    nas::sm::SmCause,
    ngap::{self, HandoverCommandTransfer, Transfer},
    pfcp::{CreatedPdr, Seid, Tunnel},
    sbi::nsmf::{Error, SmContextRef, ToGnb, Updated},
};
use rusty_core_node::{Ctx, TimerId};
use rusty_core_types::Qfi;
use serde::{Deserialize, Serialize};

use super::{Asker, DataSession, answer_update, handover::refused};
use crate::{
    Smf, Timer,
    rules::{self, Downlink},
};

/// How long the UPF keeps the tunnel. Our choice: longer than a handover and what the old gNB sends
/// after it. Ours takes 15 s at most.
const LIFETIME: Duration = Duration::from_secs(30);
/// How long to wait if the UPF is busy with the session when the tunnel should go. Our choice.
const AGAIN: Duration = Duration::from_secs(1);
/// How long the UPF keeps the tunnel of a handover that was given up. Our choice: usually the phone
/// tries again within this time, and the next tunnel takes the place of this one. While the UPF removes
/// one, the phone could only go without its packets.
const UNUSED: Duration = Duration::from_secs(5);

/// The tunnel of a session from its old gNB to the new one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Relay {
    stage: RelayStage,
    timer: TimerId,
    /// Where packets go once the UPF has answered.
    then: Option<Downlink>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum RelayStage {
    /// The UPF was asked for it.
    Creating {
        /// The request of the AMF, which waits for an answer.
        update: Asker,
        /// The flows whose packets the new gNB wants.
        flows: Vec<Qfi>,
        /// Whether the UPF has one from the handover before, which this one replaces.
        has_old: bool,
    },
    Ready,
    /// The UPF was asked to remove it.
    Removing,
}

/// What the old gNB is told: where the packets go of which flows, if anywhere.
pub(super) fn command(forwarding: Option<(ngap::Tunnel, &[Qfi])>) -> Option<Transfer> {
    let command = match forwarding {
        Some((tunnel, flows)) => HandoverCommandTransfer {
            forwarding: Some(tunnel),
            flows: flows.to_vec(),
        },
        None => HandoverCommandTransfer::default(),
    };
    command.encode().ok()
}

impl Smf {
    /// Asks the UPF for a tunnel to that one of the new gNB. The AMF gets its answer once the UPF
    /// has answered. Returns whether that is possible.
    pub(super) fn relay(
        &mut self,
        id: SmContextRef,
        update: Asker,
        (there, flows): (Tunnel, &[Qfi]),
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return false;
        };
        let Some(seid) = session.user_plane else {
            return false;
        };
        // One from the handover before is of no use any more.
        let has_old = match session.relay.as_ref().map(|relay| &relay.stage) {
            None => false,
            Some(RelayStage::Ready) => true,
            Some(RelayStage::Creating { .. } | RelayStage::Removing) => return false,
        };
        if self
            .modify(seid, rules::relay(there, has_old), ctx)
            .is_err()
        {
            return false;
        }
        let relay = Relay {
            stage: RelayStage::Creating {
                update,
                flows: flows.to_vec(),
                has_old,
            },
            timer: ctx.set_timer(LIFETIME, Timer::Relay(id)),
            then: None,
        };
        let session = self.data_sessions.contexts.get_mut(&id);
        if let Some(old) = session.and_then(|session| session.relay.replace(Box::new(relay))) {
            ctx.cancel_timer(old.timer);
        }
        true
    }

    /// The UPF answered a change of a session. Returns whether that was about the tunnel between the
    /// gNBs. `created` is absent if the UPF refused, and then packets are not forwarded.
    pub(super) fn relay_answered(
        &mut self,
        id: SmContextRef,
        created: Option<&[CreatedPdr]>,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let session = self.data_sessions.contexts.get_mut(&id);
        let Some(DataSession {
            relay, user_plane, ..
        }) = session
        else {
            return false;
        };
        let Some(asked) = relay
            .as_mut()
            .filter(|relay| relay.stage != RelayStage::Ready)
        else {
            return false;
        };
        let (then, timer) = (asked.then.take(), asked.timer);
        let stage = core::mem::replace(&mut asked.stage, RelayStage::Ready);
        let tunnel = created.and_then(rules::relay_tunnel);
        // If the UPF refuses, it still has what it had (TS 29.244 §6.3.3.3). Then the timer tries again.
        let keeps_old = created.is_none()
            && match stage {
                RelayStage::Creating { has_old, .. } => has_old,
                RelayStage::Ready | RelayStage::Removing => true,
            };
        if tunnel.is_none() && !keeps_old {
            *relay = None;
            ctx.cancel_timer(timer);
        }
        let seid = *user_plane;
        if let RelayStage::Creating { update, flows, .. } = stage {
            let forwarding = tunnel.map(|tunnel| (tunnel, &flows[..]));
            // Encoding never fails with the flows that a gNB listed.
            let command = command(forwarding).or_else(|| command(None));
            let result = command.map(|command| Updated {
                nas: None,
                gnb: Some(ToGnb::HandOver(command)),
            });
            let result = result.ok_or_else(|| refused(Error::SystemFailure));
            answer_update(update, result, ctx);
        }
        if let (Some(seid), Some(then)) = (seid, then) {
            self.change_downlink(id, seid, then, ctx);
        }
        true
    }

    /// Changes where packets for the phone go, as soon as the UPF has answered about the tunnel
    /// between the gNBs.
    pub(super) fn change_downlink(
        &mut self,
        id: SmContextRef,
        seid: Seid,
        change: Downlink,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get_mut(&id);
        let relay = session.and_then(|session| session.relay.as_mut());
        if let Some(relay) = relay.filter(|relay| relay.stage != RelayStage::Ready) {
            relay.then = Some(change);
        } else if self.modify(seid, change.request(), ctx).is_err() {
            self.user_plane_failed(id, SmCause::NetworkFailure, ctx);
        }
    }

    /// The phone stays at the old gNB, so nobody needs the tunnel for now. It does not stay long, because
    /// with it, the other gNB can send as the phone.
    pub(super) fn relay_not_needed(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get_mut(&id);
        if let Some(relay) = session.and_then(|session| session.relay.as_mut()) {
            ctx.cancel_timer(relay.timer);
            relay.timer = ctx.set_timer(UNUSED, Timer::Relay(id));
        }
    }

    /// The old gNB sends nothing any more (TS 23.502 §4.9.1.3.3, step 15).
    pub(crate) fn relay_expired(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        let Some((seid, relay)) = session.and_then(|it| Some((it.user_plane?, it.relay.as_ref()?)))
        else {
            return;
        };
        let is_asked =
            relay.stage == RelayStage::Ready && self.modify(seid, rules::end_relay(), ctx).is_ok();
        let timer = ctx.set_timer(if is_asked { LIFETIME } else { AGAIN }, Timer::Relay(id));
        let session = self.data_sessions.contexts.get_mut(&id);
        if let Some(relay) = session.and_then(|session| session.relay.as_mut()) {
            relay.timer = timer;
            if is_asked {
                relay.stage = RelayStage::Removing;
            }
        }
    }
}

impl DataSession {
    /// Forgets the tunnel between the gNBs, because the UPF has nothing of the session any more.
    pub(super) fn end_relay(&mut self, ctx: &mut Ctx<'_, Smf>) {
        let Some(relay) = self.relay.take() else {
            return;
        };
        ctx.cancel_timer(relay.timer);
        if let RelayStage::Creating { update, .. } = relay.stage {
            answer_update(update, Err(refused(Error::UpfNotResponding)), ctx);
        }
    }
}
