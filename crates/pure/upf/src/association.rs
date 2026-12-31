//! Associations with SMFs (TS 29.244 §6.2.6 to §6.2.8), and whether they still work
//! (TS 23.527 §4.2).
//!
//! TS 23.007 §19A says how the start time in heartbeats shows a restart, and we are
//! stricter: only the answer to our own heartbeat counts. It is newer than everything
//! before it, so any other time than the last one means a restart, even an earlier one.
//! A request can have been under way since before a restart. If its time is unexpected,
//! we ask at once.

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::pfcp::{
    self, AssociationReleaseRequest, AssociationReleaseResponse, AssociationSetupRequest,
    AssociationSetupResponse, AssociationUpdateRequest, AssociationUpdateResponse, Body, Cause,
    CpFeatures, HeartbeatRequest, HeartbeatResponse, Timestamp, UpFeatures,
    delivery::{Failure, ReplyTo},
};
use rusty_core_node::{Ctx, NodeId, Time, TimerId};
use serde::{Deserialize, Serialize};

use crate::{End, Event, Purpose, Timer, Upf};

/// Time between a heartbeat and the next. Our choice: the shortest that TS 23.007 §20.1
/// allows for the echo of GTP, which has the same purpose.
const HEARTBEAT_PERIOD: Duration = Duration::from_secs(60);

/// How long an SMF can be silent before the UPF deletes its sessions. TS 23.527 §4.4.3
/// leaves the time to us.
///
/// It is longer than the heartbeats of an SMF can be apart. If the UPF gave up because
/// only its own ones got lost, the SMF would not notice, and go on with sessions that
/// are gone.
const UNREACHABLE_AFTER: Duration = Duration::from_secs(120);

/// An association with an SMF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Association {
    /// Name of the SMF.
    name: pfcp::NodeId,
    /// When it started, from its last answer to a heartbeat.
    started: Option<Timestamp>,
    /// The next heartbeat. `None` while one is under way.
    heartbeat: Option<TimerId>,
    /// When the last message came.
    heard: Time,
    /// Whether it wants to know if the UPF has too much to do.
    uses_overload: bool,
}

impl Association {
    pub(crate) const fn uses_overload(&self) -> bool {
        self.uses_overload
    }
}

impl Upf {
    /// Accepts an association with an SMF of the configuration. One that is there already is replaced, and
    /// its sessions are deleted (TS 29.244 §6.2.6.2.2).
    pub(crate) fn setup_requested(
        &mut self,
        smf: NodeId,
        request: AssociationSetupRequest,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if !self.config.smfs.contains(&smf) {
            let cause = Cause::RequestRejected;
            ctx.emit(|| Event::Refused { cause, rule: None });
            let response = AssociationSetupResponse {
                node: self.config.name.clone(),
                cause,
                started: None,
                up_features: UpFeatures::default(),
                cp_features: CpFeatures::default(),
            };
            self.answer(reply, None, response, ctx);
            return;
        }
        // The name identifies an SMF, so it may also have moved to another address.
        let mut old = self.associations.iter();
        let moved = old.find(|(peer, old)| **peer != smf && old.name == request.node);
        let moved = moved.map(|(&peer, _)| peer);
        for peer in moved.into_iter().chain([smf]) {
            self.end(peer, End::Replaced, ctx);
        }
        let association = Association {
            name: request.node,
            started: None,
            heartbeat: None,
            heard: ctx.now(),
            uses_overload: request.cp_features.contains(CpFeatures::OVRL),
        };
        self.associations.insert(smf, association);
        ctx.emit(|| Event::Associated(smf));
        let response = AssociationSetupResponse {
            node: self.config.name.clone(),
            cause: Cause::RequestAccepted,
            started: Some(self.started),
            // It has to choose the tunnels and to send end markers, and to say so (TS 29.244
            // §5.5.1 and §5.3.2). It can count packets.
            up_features: UpFeatures::FTUP | UpFeatures::EMPU | UpFeatures::MNOP,
            cp_features: CpFeatures::default(),
        };
        self.answer(reply, None, response, ctx);
        // Only heartbeats show a restart, so the first one must not wait. An SMF that
        // restarts before it answers one is only noticed when it asks for a new
        // association.
        self.send_heartbeat(smf, ctx);
    }

    /// The UPF uses no feature of an SMF, so there is nothing to update.
    pub(crate) fn update_requested(
        &mut self,
        smf: NodeId,
        request: &AssociationUpdateRequest,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let response = AssociationUpdateResponse {
            node: self.config.name.clone(),
            cause: self.cause_for(smf, &request.node, ctx),
            up_features: None,
            cp_features: None,
        };
        self.answer(reply, None, response, ctx);
    }

    /// Always accepts, unless there is nothing to release (TS 29.244 §6.2.8.3 and
    /// §8.2.1).
    pub(crate) fn release_requested(
        &mut self,
        smf: NodeId,
        request: &AssociationReleaseRequest,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let cause = self.cause_for(smf, &request.node, ctx);
        let node = self.config.name.clone();
        let response = AssociationReleaseResponse { node, cause };
        // Before the end of the association, after which no answer is kept.
        self.answer(reply, None, response, ctx);
        if cause.is_accepted() {
            self.end(smf, End::Released, ctx);
        }
    }

    /// Whether to accept a request that needs an association. The SMF has to use the same
    /// name as when it set it up (TS 29.244 §5.8.1, §5.8.3 and §8.2.1).
    pub(crate) fn cause_for(
        &self,
        smf: NodeId,
        name: &pfcp::NodeId,
        ctx: &mut Ctx<'_, Self>,
    ) -> Cause {
        let association = self.associations.get(&smf);
        if association.is_some_and(|association| association.name == *name) {
            return Cause::RequestAccepted;
        }
        let cause = Cause::NoEstablishedPfcpAssociation;
        ctx.emit(|| Event::Refused { cause, rule: None });
        cause
    }

    /// The SMF still works.
    pub(crate) fn hear(&mut self, smf: NodeId, ctx: &Ctx<'_, Self>) {
        if let Some(association) = self.associations.get_mut(&smf) {
            association.heard = ctx.now();
        }
    }

    pub(crate) fn is_associated(&self, smf: NodeId) -> bool {
        self.associations.contains_key(&smf)
    }

    /// Ends an association and deletes its sessions, if there is one.
    fn end(&mut self, smf: NodeId, reason: End, ctx: &mut Ctx<'_, Self>) {
        let Some(association) = self.associations.remove(&smf) else {
            return;
        };
        self.delivery.give_up(smf, ctx);
        if let Some(timer) = association.heartbeat {
            ctx.cancel_timer(timer);
        }
        let sessions = self.sessions.iter();
        let ended = sessions.filter(|(_, session)| session.smf() == smf);
        let ended: Vec<_> = ended.map(|(&id, _)| id).collect();
        for &id in &ended {
            self.give_up_buffered(id, ctx);
            self.give_up_early(id, ctx);
            // Nobody hears the reports.
            self.end_usage(id, ctx);
            self.remove(id);
        }
        let sessions = ended.len();
        ctx.emit(|| Event::AssociationEnded {
            smf,
            reason,
            sessions,
        });
    }

    pub(crate) fn send_heartbeat(&mut self, smf: NodeId, ctx: &mut Ctx<'_, Self>) {
        let Some(association) = self.associations.get_mut(&smf) else {
            return;
        };
        association.heartbeat = None;
        let request = HeartbeatRequest {
            started: self.started,
        };
        if let Err(error) = self
            .delivery
            .request(smf, None, request, Purpose::Heartbeat, ctx)
        {
            ctx.emit(|| Event::NotSent(error));
        }
    }

    pub(crate) fn heartbeat_answered(
        &mut self,
        smf: NodeId,
        result: Result<Body, Failure>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(association) = self.associations.get_mut(&smf) else {
            return;
        };
        match result {
            Ok(Body::HeartbeatResponse(response)) => {
                if *association.started.get_or_insert(response.started) != response.started {
                    // TS 23.527 §4.4.2.
                    return self.end(smf, End::Restarted, ctx);
                }
            }
            Err(reason) if ctx.now().since(association.heard) >= UNREACHABLE_AFTER => {
                // TS 23.527 §4.4.3.
                return self.end(smf, End::Failed(reason), ctx);
            }
            // The delivery only passes on a response of the right kind.
            Ok(_) | Err(_) => {}
        }
        let timer = ctx.set_timer(HEARTBEAT_PERIOD, Timer::Heartbeat(smf));
        association.heartbeat = Some(timer);
    }

    /// Answers also peers that the UPF does not know (TS 29.244 §6.2.2.2).
    pub(crate) fn heartbeat_requested(
        &mut self,
        smf: NodeId,
        request: &HeartbeatRequest,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let response = HeartbeatResponse {
            started: self.started,
        };
        self.answer(reply, None, response, ctx);
        if let Some(association) = self.associations.get_mut(&smf)
            && association.started != Some(request.started)
            && let Some(timer) = association.heartbeat.take()
        {
            ctx.cancel_timer(timer);
            self.send_heartbeat(smf, ctx);
        }
    }
}
