//! Moves the tunnel of a session to another gNB when its phone moves over N2 (TS 23.502
//! §4.9.1.3, TS 29.502 §5.2.2.3.4) or moved over Xn (TS 23.502 §4.9.1.2, TS 29.502 §5.2.2.3.3).
//! Packets go to the old gNB until the phone is at the new one.
//!
//! The gNB of a phone can also have them sent to another gNB while the phone stays (TS 23.502 §4.14.1).

use alloc::{boxed::Box, vec::Vec};

use rusty_core_codec::{
    nas::NasContainer,
    ngap::{
        Cause, CauseRadioNetwork, HandoverAcceptedTransfer, HandoverCommandTransfer,
        HandoverRefusedTransfer, HandoverRequiredTransfer, ModifyConfirmTransfer,
        ModifyIndicationTransfer, PathNotSwitchedTransfer, PathSwitchTransfer,
        PathSwitchedTransfer, SetupRequestTransfer, Transfer,
    },
    pfcp::Tunnel,
    sbi::nsmf::{Error, FromGnb, HandoverState, SmContextRef, ToGnb, UpdateError, Updated},
};
use rusty_core_node::Ctx;
use serde::{Deserialize, Serialize};

use super::{
    Asker, DataSession, Stage, Switch, Way, answer_update, relay::commanded, update_error,
};
use crate::{NotForwarded, Smf, rules};

/// A handover that is under way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Handover {
    /// The new gNB was asked to take the session.
    Preparing {
        /// Whether the old one can send packets there without the UPF.
        has_direct_path: bool,
    },
    Prepared {
        /// That of the new gNB for packets to the phone.
        tunnel: Tunnel,
        /// Whether the UPF was asked for one between the gNBs.
        has_relay: bool,
    },
}

impl Smf {
    /// The AMF says how far a handover is. If the answer is an error, there is none any more
    /// (TS 29.502 §5.2.2.3.4.2, steps 2b and 4b).
    pub(super) fn hand_over(
        &mut self,
        id: SmContextRef,
        update: Asker,
        state: HandoverState,
        (nas, gnb): (Option<&NasContainer>, Option<&FromGnb>),
        ctx: &mut Ctx<'_, Self>,
    ) {
        let result = match (state, nas, gnb) {
            (HandoverState::Preparing, None, Some(FromGnb::HandoverRequired(transfer))) => {
                // The new gNB gets the session as it was before a change that goes on.
                self.stop_change(id, ctx);
                self.prepare_handover(id, transfer)
            }
            (HandoverState::Prepared, None, Some(FromGnb::HandoverAccepted(transfer))) => {
                self.handover_accepted(id, update, transfer, ctx);
                // If it cannot go on, a change of the policy can.
                return self.apply_policy(id, ctx);
            }
            // The phone can still move without this session. Then the AMF has it suspended.
            (HandoverState::Prepared, None, Some(FromGnb::HandoverRefused(_))) => {
                Err(refused(Error::HandoverRefused))
            }
            (HandoverState::Completed, None, None) => {
                return self.complete_handover(id, update, ctx);
            }
            (HandoverState::Cancelled, None, None) => {
                let session = self.data_sessions.contexts.get(&id);
                let handover = session.and_then(|session| session.handover.as_deref());
                // Without its own, there can still be the one of the last handover.
                if let Some(Handover::Prepared {
                    has_relay: true, ..
                }) = handover
                {
                    self.relay_not_needed(id, ctx);
                }
                self.set_handover(id, None);
                Ok(Updated::default())
            }
            // Also with a message of the phone, which the AMF does not join with this.
            _ => Err(update_error(Error::N2SmError)),
        };
        if result.is_err() {
            self.set_handover(id, None);
        }
        answer_update(update, result, ctx);
        // The policy can have changed while the phone was about to move.
        self.apply_policy(id, ctx);
    }

    fn set_handover(&mut self, id: SmContextRef, handover: Option<Handover>) {
        if let Some(session) = self.data_sessions.contexts.get_mut(&id) {
            session.handover = handover.map(Box::new);
        }
    }

    /// Preparation, step 7: the new gNB needs the same as the old one did. It can always get what the
    /// old one has left through the UPF, which reaches all gNBs, so nothing says that this is
    /// impossible.
    fn prepare_handover(
        &mut self,
        id: SmContextRef,
        transfer: &Transfer,
    ) -> Result<Updated, UpdateError> {
        let Ok(HandoverRequiredTransfer { has_direct_path }) =
            HandoverRequiredTransfer::decode(&transfer.0)
        else {
            return Err(refused(Error::N2SmError));
        };
        let session = self.data_sessions.contexts.get(&id);
        let session = session.filter(|session| session.stage == Stage::Active);
        let for_gnb = session.and_then(|session| session.for_gnb.clone());
        let for_gnb = for_gnb.ok_or_else(|| refused(Error::SystemFailure))?;
        self.set_handover(id, Some(Handover::Preparing { has_direct_path }));
        Ok(Updated {
            nas: None,
            gnb: Some(ToGnb::SetUp(for_gnb)),
        })
    }

    /// Preparation, step 11. If the new gNB wants the packets that the old one still has, that one is
    /// told where to send them: straight there, or to the UPF.
    fn handover_accepted(
        &mut self,
        id: SmContextRef,
        update: Asker,
        transfer: &Transfer,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get(&id);
        let handover = session.and_then(|session| session.handover.as_deref());
        let Some(&Handover::Preparing { has_direct_path }) = handover else {
            self.set_handover(id, None);
            return answer_update(update, Err(refused(Error::SystemFailure)), ctx);
        };
        let accepted = HandoverAcceptedTransfer::decode(&transfer.0).ok();
        let tunnel = accepted.as_ref().and_then(|accepted| {
            let flows = accepted.flows.iter().map(|flow| flow.id);
            rules::gnb_tunnel(accepted.downlink, flows)
        });
        let prepared = |has_relay| tunnel.map(|tunnel| Handover::Prepared { tunnel, has_relay });
        self.set_handover(id, prepared(false));
        let (Some(accepted), Some(_)) = (accepted, tunnel) else {
            return answer_update(update, Err(refused(Error::N2SmError)), ctx);
        };
        let flows = accepted.flows.iter().filter(|flow| flow.is_forwarded);
        let flows: Vec<_> = flows.map(|flow| flow.id).collect();
        let there = accepted.forwarding;
        let usable = there.and_then(|there| rules::gnb_tunnel(there, flows.iter().copied()));
        let direct = there.filter(|_| has_direct_path && usable.is_some());
        if there.is_some() && usable.is_none() && !flows.is_empty() {
            self.does_not_forward(id, NotForwarded::Unusable, ctx);
        }
        if direct.is_none()
            && let Some(there) = usable
            && self.relay(id, update, (there, &flows), ctx)
        {
            self.set_handover(id, prepared(true));
            return;
        }
        // The UPF gets no tunnels for radio bearers, whose packets the old gNB then drops.
        let bearers = has_direct_path.then_some(accepted.bearers);
        let command = HandoverCommandTransfer {
            forwarding: direct,
            flows: direct.map_or_default(|_| flows),
            bearers: bearers.unwrap_or_default(),
        };
        answer_update(update, commanded(&command), ctx);
    }

    /// Execution, steps 7 to 11: from now on, packets go to the new gNB.
    fn complete_handover(&mut self, id: SmContextRef, update: Asker, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        let prepared = session.and_then(|session| Some((session.user_plane?, session)));
        let Some((seid, Some(Handover::Prepared { tunnel, .. }))) =
            prepared.map(|(seid, session)| (seid, session.handover.as_deref().copied()))
        else {
            self.set_handover(id, None);
            answer_update(update, Err(update_error(Error::SystemFailure)), ctx);
            return self.apply_policy(id, ctx);
        };
        let way = Way::HandedOver;
        let switch = Switch {
            update,
            tunnel,
            way,
        };
        self.connect(id, seid, switch, ctx);
    }

    /// The phone moved to another gNB, which got the session from the old one. If the answer is
    /// an error, nothing changes, and the AMF has to take the user plane down.
    pub(super) fn switch_path(
        &mut self,
        id: SmContextRef,
        update: Asker,
        transfer: &Transfer,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let wanted = PathSwitchTransfer::decode(&transfer.0).ok();
        let tunnel = wanted.and_then(|wanted| rules::gnb_tunnel(wanted.downlink, wanted.flows));
        let way = Way::Switched;
        let Some(tunnel) = tunnel else {
            return answer_update(update, Err(not_switched(way, Error::N2SmError)), ctx);
        };
        let switch = Switch {
            update,
            tunnel,
            way,
        };
        let session = self.data_sessions.contexts.get_mut(&id);
        match session.map(|session| (&mut session.stage, session.user_plane)) {
            // If the old gNB was setting it up, for the first time or again, its answer comes later or
            // never. It did so before it sent the phone away, or the new one would not have the session.
            Some((Stage::Active | Stage::Activating | Stage::Offering(_), Some(seid))) => {
                self.connect(id, seid, switch, ctx);
            }
            // The UPF is still busy with the tunnel before.
            Some((
                Stage::Connecting {
                    then_suspend,
                    then_activate,
                    then_switch,
                    ..
                },
                _,
            )) => {
                if let Some(outdated) = then_switch.replace(Box::new(switch)) {
                    outdated.refuse(Error::SystemFailure, ctx);
                }
                if let Some(done) = then_suspend.take() {
                    answer_update(done, Ok(Updated::default()), ctx);
                }
                if let Some(outdated) = then_activate.take() {
                    answer_update(outdated, Err(update_error(Error::SystemFailure)), ctx);
                }
            }
            _ => switch.refuse(Error::SystemFailure, ctx),
        }
    }

    /// The gNB of the phone wants its packets in another tunnel, which can be that of another gNB
    /// (TS 23.502 §4.14.1, step 2). If the answer is an error, nothing changes.
    pub(super) fn move_tunnel(
        &mut self,
        id: SmContextRef,
        update: Asker,
        transfer: &Transfer,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let wanted = ModifyIndicationTransfer::decode(&transfer.0).ok();
        let tunnel = wanted.and_then(|wanted| rules::gnb_tunnel(wanted.downlink, wanted.flows));
        let way = Way::Moved;
        let Some(tunnel) = tunnel else {
            return answer_update(update, Err(not_switched(way, Error::N2SmError)), ctx);
        };
        let switch = Switch {
            update,
            tunnel,
            way,
        };
        let session = self.data_sessions.contexts.get_mut(&id);
        match session.map(|session| (&mut session.stage, session.user_plane)) {
            Some((Stage::Active, Some(seid))) => self.connect(id, seid, switch, ctx),
            // The UPF is still busy with the tunnel before.
            Some((
                Stage::Connecting {
                    then_suspend: None,
                    then_activate: None,
                    then_switch,
                    ..
                },
                _,
            )) => {
                if let Some(outdated) = then_switch.replace(Box::new(switch)) {
                    outdated.refuse(Error::SystemFailure, ctx);
                }
            }
            // The gNB does not have the session, or not for long.
            _ => switch.refuse(Error::SystemFailure, ctx),
        }
    }
}

impl DataSession {
    /// What a gNB gets that asked for another tunnel, once the UPF uses it. The UPF still has the
    /// tunnel that the session had from the beginning.
    pub(super) fn for_asking_gnb(&self, way: Way) -> Option<ToGnb> {
        if matches!(way, Way::SetUp | Way::HandedOver) {
            return None;
        }
        let Transfer(for_gnb) = self.for_gnb.as_ref()?;
        let SetupRequestTransfer { uplink, flows, .. } =
            SetupRequestTransfer::decode(for_gnb).ok()?;
        if way == Way::Moved {
            let transfer = ModifyConfirmTransfer {
                flows: flows.iter().map(|flow| flow.id).collect(),
                uplink,
                failed_flows: Vec::new(),
            };
            return transfer.encode().ok().map(ToGnb::TunnelMoved);
        }
        let transfer = PathSwitchedTransfer {
            uplink: Some(uplink),
        };
        transfer.encode().ok().map(ToGnb::PathSwitched)
    }
}

/// The session cannot move. The old gNB is told why.
pub(super) fn refused(error: Error) -> UpdateError {
    let cause = CauseRadioNetwork::HoFailureInTarget5gcNgranNodeOrTargetSystem;
    let transfer = HandoverRefusedTransfer {
        cause: Cause::RadioNetwork(cause),
    };
    UpdateError {
        // Encoding never fails.
        gnb: transfer.encode().ok().map(ToGnb::DoNotHandOver),
        ..update_error(error)
    }
}

/// Packets cannot go through the tunnel that a gNB wants, which is told so. A transfer for each case
/// has the same content (TS 38.413 §9.3.4.20, §9.3.4.22).
pub(super) fn not_switched(way: Way, error: Error) -> UpdateError {
    let cause = Cause::RadioNetwork(CauseRadioNetwork::Unspecified);
    // Encoding never fails.
    let transfer = PathNotSwitchedTransfer { cause }.encode().ok();
    let command = if way == Way::Moved {
        ToGnb::TunnelNotMoved
    } else {
        ToGnb::PathNotSwitched
    };
    UpdateError {
        gnb: transfer.map(command),
        ..update_error(error)
    }
}
