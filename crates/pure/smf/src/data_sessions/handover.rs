//! Moves the tunnel of a session to another gNB when its phone moves over N2 (TS 23.502
//! §4.9.1.3, TS 29.502 §5.2.2.3.4) or moved over Xn (TS 23.502 §4.9.1.2, TS 29.502 §5.2.2.3.3).
//! Packets go to the old gNB until the phone is at the new one.
//!
//! The gNB of a phone can also have them sent to another gNB while the phone stays (TS 23.502 §4.14.1).

use alloc::{boxed::Box, vec::Vec};

use rusty_core_codec::{
    nas::{NasContainer, sm::SmCause},
    ngap::{
        Cause, CauseRadioNetwork, HandoverAcceptedTransfer, HandoverCommandTransfer,
        HandoverRefusedTransfer, HandoverRequiredTransfer, ModifyConfirmTransfer,
        ModifyIndicationTransfer, PathNotSwitchedTransfer, PathSwitchTransfer,
        PathSwitchedTransfer, SetupFailureTransfer, SetupRequestTransfer, Transfer,
    },
    pfcp::Tunnel,
    sbi::nsmf::{Error, FromGnb, HandoverState, SmContextRef, ToGnb, Updated},
    session::{Protected, SecurityPolicy},
};
use rusty_core_node::Ctx;
use serde::{Deserialize, Serialize};

use super::{
    Asker, DataSession, NotUpdated, Stage, Switched, Way, modification::refused_flows,
    protection::is_unprotected, relay::commanded, update_error,
};
use crate::{Event, NotForwarded, Smf, flows::Numbers, rules};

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
        /// The flows for which the new gNB has no room.
        refused: Numbers,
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
        let mut ends = false;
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
            (HandoverState::Prepared, None, Some(FromGnb::HandoverRefused(transfer))) => {
                let failure = SetupFailureTransfer::decode(&transfer.0);
                let session = self.data_sessions.contexts.get(&id);
                // Otherwise it ends already, and the phone answers the first command.
                let is_offered = session.is_some_and(|session| session.stage.is_offered());
                ends = is_offered && failure.is_ok_and(|failure| is_unprotected(failure.cause));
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
        self.answer_update(update, result, ctx);
        if ends {
            // TS 23.502 §4.9.1.3.2, step 10.
            self.tell_unprotected(id, ctx);
            return self.release_from_network(id, SmCause::NetworkFailure, ctx);
        }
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
    ) -> Result<Updated, NotUpdated> {
        let Ok(HandoverRequiredTransfer { has_direct_path }) =
            HandoverRequiredTransfer::decode(&transfer.0)
        else {
            return Err(refused(Error::N2SmError));
        };
        let session = self.data_sessions.contexts.get(&id);
        let session = session.filter(|session| session.stage.can_move());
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
            return self.answer_update(update, Err(refused(Error::SystemFailure)), ctx);
        };
        let accepted = HandoverAcceptedTransfer::decode(&transfer.0).ok();
        let accepted =
            accepted.filter(|accepted| self.accepts_protection(id, accepted.protected, ctx));
        let tunnel = accepted.as_ref().and_then(|accepted| {
            let flows = accepted.flows.iter().map(|flow| flow.id);
            rules::gnb_tunnel(accepted.downlink, flows)
        });
        let no_room = accepted
            .as_ref()
            .map_or_default(|accepted| refused_flows(&accepted.failed_flows));
        let prepared = |has_relay| {
            tunnel.map(|tunnel| Handover::Prepared {
                tunnel,
                refused: no_room,
                has_relay,
            })
        };
        self.set_handover(id, prepared(false));
        let (Some(accepted), Some(_)) = (accepted, tunnel) else {
            return self.answer_update(update, Err(refused(Error::N2SmError)), ctx);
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
        self.answer_update(update, commanded(&command), ctx);
    }

    /// Execution, steps 7 to 11: from now on, packets go to the new gNB.
    fn complete_handover(&mut self, id: SmContextRef, update: Asker, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        let session = session.filter(|session| session.stage.can_move());
        let is_busy = session.is_some_and(|session| session.stage != Stage::Active);
        let prepared = session.and_then(|session| Some((session.user_plane?, session)));
        let Some((
            seid,
            Some(Handover::Prepared {
                tunnel, refused, ..
            }),
        )) = prepared.map(|(seid, session)| (seid, session.handover.as_deref().copied()))
        else {
            self.set_handover(id, None);
            self.answer_update(update, Err(update_error(Error::SystemFailure)), ctx);
            return self.apply_policy(id, ctx);
        };
        self.gnb_took(id, refused, ctx);
        let way = Way::HandedOver;
        if is_busy {
            self.connect_next(id, (update, tunnel, way), ctx);
        } else {
            self.connect(id, seid, tunnel, (update, way), ctx);
        }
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
        let switch = PathSwitchTransfer::decode(&transfer.0).ok();
        let accepted = switch.and_then(|switch| {
            let switched = self.check_security(id, switch.security, ctx)?;
            let flows = switch.flows.clone();
            let tunnel = rules::gnb_tunnel(switch.downlink, switch.flows)?;
            Some((tunnel, flows, switched))
        });
        let Some((tunnel, flows, switched)) = accepted else {
            return self.answer_update(
                update,
                Err(not_switched(ToGnb::PathNotSwitched, Error::N2SmError)),
                ctx,
            );
        };
        // It only names those that it took.
        let session = self.data_sessions.contexts.get(&id);
        let policy = session.and_then(|session| session.policy.as_deref());
        let refused = policy.map_or_default(|policy| policy.missing(&flows));
        self.gnb_took(id, refused, ctx);
        let session = self.data_sessions.contexts.get_mut(&id);
        match session.map(|session| (&mut session.stage, session.user_plane)) {
            // If the old gNB was setting it up, for the first time or again, its answer comes later or
            // never. It did so before it sent the phone away, or the new one would not have the session.
            // If the session was quiet, the phone left before the old gNB let go of it.
            Some((
                Stage::Active
                | Stage::Activating
                | Stage::Offering(_)
                | Stage::Suspended
                | Stage::Suspending {
                    update: None,
                    then_activate: None,
                    ..
                },
                Some(seid),
            )) => {
                self.connect(id, seid, tunnel, (update, Way::Switched(switched)), ctx);
            }
            Some((Stage::Connecting { .. }, _)) => {
                self.connect_next(id, (update, tunnel, Way::Switched(switched)), ctx);
            }
            // The phone left before the old gNB could tell it. Without its session it might lose its
            // connection, so it moves with it and hears of the end there.
            Some((Stage::Releasing(release), _)) => {
                release.moves();
                let gnb = self
                    .data_sessions
                    .contexts
                    .get(&id)
                    .and_then(|session| session.for_asking_gnb(Way::Switched(switched)));
                self.answer_update(update, Ok(Updated { nas: None, gnb }), ctx);
                self.tell_of_release_soon(id, ctx);
            }
            _ => {
                let error = not_switched(ToGnb::PathNotSwitched, Error::SystemFailure);
                self.answer_update(update, Err(error), ctx);
            }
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
            return self.answer_update(update, Err(way.refused(Error::N2SmError)), ctx);
        };
        let session = self.data_sessions.contexts.get(&id);
        match session.map(|session| (&session.stage, session.user_plane)) {
            Some((Stage::Active, Some(seid))) => self.connect(id, seid, tunnel, (update, way), ctx),
            Some((
                Stage::Connecting {
                    then_suspend: None,
                    then_activate: None,
                    ..
                },
                _,
            )) => self.connect_next(id, (update, tunnel, way), ctx),
            // The gNB does not have the session, or not for long.
            _ => self.answer_update(update, Err(way.refused(Error::SystemFailure)), ctx),
        }
    }

    /// Compares what the old gNB told the new one about the protection of the packets with what the SMF
    /// wants (TS 33.501 §6.6.1). `None` if the new one knows it and does not follow it.
    ///
    /// That it was told nothing also counts as a difference. The clause does not mention it, but
    /// otherwise the new gNB would go by its own settings.
    fn check_security(
        &self,
        id: SmContextRef,
        named: Option<(SecurityPolicy, Protected)>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<Switched> {
        let session = self.data_sessions.contexts.get(&id);
        let ours = session.and_then(|session| Some((session, session.security()?)));
        let told = named.map(|(policy, _)| policy.wanted);
        let corrects_security = ours.is_some_and(|(_, policy)| told != Some(policy.wanted));
        if corrects_security {
            if let Some((session, _)) = ours {
                ctx.emit(|| Event::WrongProtection {
                    supi: session.supi,
                    session: session.session,
                    told,
                });
            }
        } else if !self.accepts_protection(id, named.map(|(_, protected)| protected), ctx) {
            return None;
        }
        Some(Switched { corrects_security })
    }

    /// The gNB of the phone does not have the session, or not any more.
    pub(super) fn let_go(
        &mut self,
        id: SmContextRef,
        update: Asker,
        transfer: &Transfer,
        ctx: &mut Ctx<'_, Self>,
    ) {
        // Both messages with this transfer have the same fields.
        let reason = PathNotSwitchedTransfer::decode(&transfer.0);
        let session = self.data_sessions.contexts.get(&id);
        let is_offered = session.is_some_and(|session| session.stage.is_offered());
        if is_offered && reason.is_ok_and(|reason| is_unprotected(reason.cause)) {
            self.release_unprotected(id, update, ctx);
        } else {
            self.suspend(id, update, ctx);
        }
    }

    /// The UPF is still busy with one tunnel, and the packets have to go through this one after
    /// that. What waited for something else is outdated.
    pub(super) fn connect_next(
        &mut self,
        id: SmContextRef,
        next: (Asker, Tunnel, Way),
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get_mut(&id);
        let Some(Stage::Connecting {
            then_suspend,
            then_activate,
            then_connect,
            ..
        }) = session.map(|session| &mut session.stage)
        else {
            return;
        };
        let earlier = then_connect.replace(Box::new(next));
        let (then_suspend, then_activate) = (then_suspend.take(), then_activate.take());
        if let Some((outdated, _, way)) = earlier.map(|earlier| *earlier) {
            self.answer_update(outdated, Err(way.refused(Error::SystemFailure)), ctx);
        }
        if let Some(done) = then_suspend {
            self.answer_update(done, Ok(Updated::default()), ctx);
        }
        if let Some(outdated) = then_activate {
            self.answer_update(outdated, Err(update_error(Error::SystemFailure)), ctx);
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
        let SetupRequestTransfer {
            uplink,
            security,
            flows,
            ..
        } = SetupRequestTransfer::decode(for_gnb).ok()?;
        let Way::Switched(switch) = way else {
            let transfer = ModifyConfirmTransfer {
                flows: flows.iter().map(|flow| flow.id).collect(),
                uplink,
                failed_flows: Vec::new(),
            };
            return transfer.encode().ok().map(ToGnb::TunnelMoved);
        };
        let transfer = PathSwitchedTransfer {
            uplink: Some(uplink),
            security: security.filter(|_| switch.corrects_security),
        };
        transfer.encode().ok().map(ToGnb::PathSwitched)
    }
}

/// The session cannot move. The old gNB is told why.
pub(super) fn refused(error: Error) -> NotUpdated {
    let cause = CauseRadioNetwork::HoFailureInTarget5gcNgranNodeOrTargetSystem;
    let transfer = HandoverRefusedTransfer {
        cause: Cause::RadioNetwork(cause),
    };
    NotUpdated {
        // Encoding never fails.
        gnb: transfer.encode().ok().map(ToGnb::DoNotHandOver),
        ..update_error(error)
    }
}

impl Way {
    /// It does not happen, and the gNB is told so.
    pub(super) fn refused(self, error: Error) -> NotUpdated {
        let answer = match self {
            Self::Moved => ToGnb::TunnelNotMoved,
            Self::SetUp | Self::HandedOver | Self::Switched(_) => ToGnb::PathNotSwitched,
        };
        not_switched(answer, error)
    }
}

/// Packets cannot go through the tunnel that a gNB wants, which is told so. Both answers have the
/// same content (TS 38.413 §9.3.4.20, §9.3.4.22).
pub(super) fn not_switched(answer: fn(Transfer) -> ToGnb, error: Error) -> NotUpdated {
    let cause = Cause::RadioNetwork(CauseRadioNetwork::Unspecified);
    let transfer = PathNotSwitchedTransfer { cause };
    NotUpdated {
        // Encoding never fails.
        gnb: transfer.encode().ok().map(answer),
        ..update_error(error)
    }
}
