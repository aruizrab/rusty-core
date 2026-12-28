//! Associations with user plane functions (TS 29.244 §6.2.6 to §6.2.9), and whether they
//! still work (TS 23.527 §4.2).
//!
//! TS 23.007 §19A says how the start time in heartbeats shows a restart, and we are
//! stricter: only the answer to our own heartbeat counts. It is newer than everything
//! before it, so any other time than the last one means a restart, even an earlier one.
//! A request can have been under way since before a restart. If its time is unexpected,
//! we ask at once.

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;

use rusty_core_codec::pfcp::{
    AssociationReleaseRequest, AssociationSetupRequest, AssociationSetupResponse,
    AssociationUpdateRequest, AssociationUpdateResponse, Body, Cause, CpFeatures, HeartbeatRequest,
    HeartbeatResponse, NodeReportRequest, NodeReportResponse, Seid, Timestamp, UpFeatures,
    delivery::{Failure, ReplyTo},
};
use rusty_core_node::{Ctx, NodeId, TimerId};
use serde::{Deserialize, Serialize};

use crate::{Event, Loss, Purpose, Smf, Timer, data_sessions::Change};

/// Time between a heartbeat and the next. Our choice: the shortest that TS 23.007 §20.1
/// allows for the echo of GTP, which has the same purpose.
const HEARTBEAT_PERIOD: Duration = Duration::from_secs(60);

/// How long to wait before a new try to set up an association. Our choice. It is never
/// zero, so that a UPF that fails at once cannot keep the SMF busy forever. The pause also lets
/// requests of before arrive, which could otherwise create a session in the new association that
/// the SMF does not know (issue #164).
const RETRY_AFTER: Duration = Duration::from_secs(5);

/// The state of the association with a UPF. One that the SMF released has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Association {
    /// The UPF was asked whether it works, and so when it started.
    Asked,
    /// The UPF was asked for an association.
    Requested { started: Timestamp },
    /// The last try failed or the association was lost. The timer starts the next try.
    Waiting(TimerId),
    /// It works.
    Up {
        /// When the UPF started, from its last answer to a heartbeat.
        started: Timestamp,
        /// Whether it can send end markers (TS 29.244 §5.3.2).
        sends_end_markers: bool,
        /// The next heartbeat. `None` while one is under way.
        heartbeat: Option<TimerId>,
    },
    /// The UPF was asked to end it.
    Releasing {
        /// Whether to set up a new one afterwards.
        again: bool,
    },
}

impl Smf {
    /// Asks a UPF for an association, unless there is one or it is on its way. The SMF
    /// does this by itself for each UPF of its configuration.
    ///
    /// It first sends a heartbeat. The answer to the setup does not tell when the UPF
    /// started, or rather, that must be ignored (TS 23.527 §4.2). Without an earlier
    /// heartbeat, a restart between the setup and the next heartbeat would stay
    /// unnoticed.
    pub fn associate(&mut self, upf: NodeId, ctx: &mut Ctx<'_, Self>) {
        match self.associations.get_mut(&upf) {
            Some(Association::Asked | Association::Requested { .. } | Association::Up { .. }) => {
                return;
            }
            Some(Association::Releasing { again }) => {
                *again = true;
                return;
            }
            // Does nothing if the timer led here.
            Some(Association::Waiting(timer)) => ctx.cancel_timer(*timer),
            None => {}
        }
        self.associations.insert(upf, Association::Asked);
        self.send_heartbeat(upf, ctx);
    }

    /// The UPF works.
    fn request_setup(&mut self, upf: NodeId, started: Timestamp, ctx: &mut Ctx<'_, Self>) {
        let request = AssociationSetupRequest {
            node: self.config.name.clone(),
            started: self.started,
            up_features: UpFeatures::default(),
            cp_features: CpFeatures::default(),
        };
        if self.request(upf, request, Purpose::Associate, ctx) {
            let requested = Association::Requested { started };
            self.associations.insert(upf, requested);
        } else {
            self.associations.remove(&upf);
            self.upf_stays_away(upf, ctx);
        }
    }

    /// Ends the association with a UPF and all its sessions, which are lost. The SMF
    /// does not set up a new one by itself.
    ///
    /// If the UPF does not answer, it may keep the sessions until the next association.
    ///
    /// To get the last usage reports, delete the sessions first (TS 29.244 §6.2.8.1).
    pub fn release(&mut self, upf: NodeId, ctx: &mut Ctx<'_, Self>) {
        self.end(upf, false, ctx);
    }

    fn end(&mut self, upf: NodeId, again: bool, ctx: &mut Ctx<'_, Self>) {
        match self.associations.get_mut(&upf) {
            None => return,
            Some(Association::Releasing { again: planned }) => {
                *planned = again;
                return;
            }
            Some(Association::Waiting(timer)) => {
                ctx.cancel_timer(*timer);
                self.associations.remove(&upf);
                ctx.emit(|| Event::AssociationReleased(upf));
                return;
            }
            // The UPF may have accepted a request that is under way.
            Some(Association::Asked | Association::Requested { .. } | Association::Up { .. }) => {}
        }
        self.stop(upf, ctx);
        let request = AssociationReleaseRequest {
            node: self.config.name.clone(),
        };
        self.associations
            .insert(upf, Association::Releasing { again });
        if !self.request(upf, request, Purpose::Release, ctx) {
            self.released(upf, ctx);
        }
    }

    /// Stops everything that is under way with a UPF.
    fn stop(&mut self, upf: NodeId, ctx: &mut Ctx<'_, Self>) {
        self.delivery.give_up(upf, ctx);
        if let Some(Association::Up {
            heartbeat: Some(timer),
            ..
        }) = self.associations.get(&upf)
        {
            ctx.cancel_timer(*timer);
        }
    }

    /// The UPF ended the association, or does not answer. In both cases there is
    /// nothing left to do.
    pub(crate) fn released(&mut self, upf: NodeId, ctx: &mut Ctx<'_, Self>) {
        let old = self.associations.remove(&upf);
        ctx.emit(|| Event::AssociationReleased(upf));
        // "When receiving the response", so not before (TS 29.244 §6.2.8.2).
        self.lose_sessions(upf, &Change::Gone, ctx);
        self.upf_stays_away(upf, ctx);
        if let Some(Association::Releasing { again: true }) = old {
            self.wait(upf, ctx);
        }
    }

    /// Gives up an association, because the UPF does not have the sessions any more that
    /// the SMF thinks it has, or could not have them.
    pub(crate) fn lose(&mut self, upf: NodeId, reason: Loss, ctx: &mut Ctx<'_, Self>) {
        self.stop(upf, ctx);
        ctx.emit(|| Event::AssociationLost { upf, reason });
        self.wait(upf, ctx);
        match reason {
            // It answered, so it works again.
            Loss::Restarted | Loss::Forgotten => {
                self.returning.insert(upf);
                self.lose_sessions(upf, &Change::Forgotten, ctx);
            }
            Loss::Failed(_) => {
                self.lose_sessions(upf, &Change::Gone, ctx);
                self.upf_stays_away(upf, ctx);
            }
        }
    }

    fn lose_sessions(&mut self, upf: NodeId, change: &Change, ctx: &mut Ctx<'_, Self>) {
        let sessions = self.sessions.iter();
        let lost = sessions.filter(|(_, session)| session.upf == upf);
        for id in lost.map(|(&id, _)| id).collect::<Vec<_>>() {
            self.sessions.remove(&id);
            ctx.emit(|| Event::SessionLost(id));
            self.user_plane_changed(id, change, ctx);
        }
    }

    fn wait(&mut self, upf: NodeId, ctx: &mut Ctx<'_, Self>) {
        let timer = ctx.set_timer(RETRY_AFTER, Timer::Associate(upf));
        self.associations.insert(upf, Association::Waiting(timer));
    }

    pub(crate) fn is_associated(&self, upf: NodeId) -> bool {
        matches!(self.associations.get(&upf), Some(Association::Up { .. }))
    }

    /// Whether the UPF of this session can send end markers.
    pub(crate) fn sends_end_markers(&self, session: Seid) -> bool {
        let session = self.sessions.get(&session);
        matches!(
            session.and_then(|session| self.associations.get(&session.upf)),
            Some(Association::Up {
                sends_end_markers: true,
                ..
            })
        )
    }

    pub(crate) fn setup_answered(
        &mut self,
        upf: NodeId,
        result: Result<Body, Failure>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(&Association::Requested { started }) = self.associations.get(&upf) else {
            return;
        };
        match result {
            Ok(Body::AssociationSetupResponse(response)) if response.cause.is_accepted() => {
                let heartbeat = Some(ctx.set_timer(HEARTBEAT_PERIOD, Timer::Heartbeat(upf)));
                let up = Association::Up {
                    started,
                    sends_end_markers: response.up_features.contains(UpFeatures::EMPU),
                    heartbeat,
                };
                self.associations.insert(upf, up);
                ctx.emit(|| Event::Associated(upf));
                self.upf_is_back(upf, ctx);
            }
            Ok(Body::AssociationSetupResponse(response)) => {
                let cause = response.cause;
                ctx.emit(|| Event::AssociationRefused { upf, cause });
                self.upf_stays_away(upf, ctx);
                self.wait(upf, ctx);
            }
            // The delivery only passes on a response of the right kind.
            Ok(_) => self.wait(upf, ctx),
            Err(reason) => self.not_associated(upf, reason, ctx),
        }
    }

    fn not_associated(&mut self, upf: NodeId, reason: Failure, ctx: &mut Ctx<'_, Self>) {
        ctx.emit(|| Event::NotAssociated { upf, reason });
        self.upf_stays_away(upf, ctx);
        self.wait(upf, ctx);
    }

    pub(crate) fn heartbeat_is_due(&mut self, upf: NodeId, ctx: &mut Ctx<'_, Self>) {
        if let Some(Association::Up { heartbeat, .. }) = self.associations.get_mut(&upf) {
            *heartbeat = None;
            self.send_heartbeat(upf, ctx);
        }
    }

    fn send_heartbeat(&mut self, upf: NodeId, ctx: &mut Ctx<'_, Self>) {
        let request = HeartbeatRequest {
            started: self.started,
        };
        self.request(upf, request, Purpose::Heartbeat, ctx);
    }

    pub(crate) fn heartbeat_answered(
        &mut self,
        upf: NodeId,
        result: Result<Body, Failure>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (known, heartbeat) = match self.associations.get_mut(&upf) {
            Some(Association::Up {
                started, heartbeat, ..
            }) => (*started, heartbeat),
            Some(Association::Asked) => return self.found(upf, result, ctx),
            _ => return,
        };
        match result {
            Ok(Body::HeartbeatResponse(response)) if response.started != known => {
                self.lose(upf, Loss::Restarted, ctx);
            }
            Ok(_) => {
                *heartbeat = Some(ctx.set_timer(HEARTBEAT_PERIOD, Timer::Heartbeat(upf)));
            }
            Err(reason) => self.lose(upf, Loss::Failed(reason), ctx),
        }
    }

    /// The heartbeat before the setup ended.
    fn found(&mut self, upf: NodeId, result: Result<Body, Failure>, ctx: &mut Ctx<'_, Self>) {
        match result {
            Ok(Body::HeartbeatResponse(response)) => {
                self.request_setup(upf, response.started, ctx);
            }
            // The delivery only passes on a response of the right kind.
            Ok(_) => self.wait(upf, ctx),
            Err(reason) => self.not_associated(upf, reason, ctx),
        }
    }

    /// Answers also peers that the SMF does not know (TS 29.244 §6.2.2.2).
    pub(crate) fn heartbeat_requested(
        &mut self,
        upf: NodeId,
        request: &HeartbeatRequest,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let response = HeartbeatResponse {
            started: self.started,
        };
        self.answer(reply, None, response, ctx);
        if let Some(Association::Up {
            started, heartbeat, ..
        }) = self.associations.get_mut(&upf)
            && *started != request.started
            && let Some(timer) = heartbeat.take()
        {
            ctx.cancel_timer(timer);
            self.send_heartbeat(upf, ctx);
        }
    }

    /// The UPF may ask for the end of the association, and the SMF does it at once, so
    /// also before the end of a graceful period (TS 29.244 §6.2.7.3.2).
    pub(crate) fn update_requested(
        &mut self,
        upf: NodeId,
        request: &AssociationUpdateRequest,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let cause = self.cause_for(upf, ctx);
        let response = AssociationUpdateResponse {
            node: self.config.name.clone(),
            cause,
            up_features: None,
            cp_features: None,
        };
        // Before the end of the association, after which no answer is kept.
        self.answer(reply, None, response, ctx);
        let wants_release = !request.release.is_empty() || request.graceful_period.is_some();
        if cause.is_accepted() && wants_release {
            self.end(upf, true, ctx);
        }
    }

    /// Only the SMF sets up associations. That the UPF may do so too is optional
    /// (TS 29.244 §6.2.6.1).
    pub(crate) fn setup_requested(&mut self, reply: ReplyTo, ctx: &mut Ctx<'_, Self>) {
        let cause = Cause::ServiceNotSupported;
        ctx.emit(|| Event::Refused(cause));
        let response = AssociationSetupResponse {
            node: self.config.name.clone(),
            cause,
            started: None,
            up_features: UpFeatures::default(),
            cp_features: CpFeatures::default(),
        };
        self.answer(reply, None, response, ctx);
    }

    pub(crate) fn node_reported(
        &mut self,
        upf: NodeId,
        report: Box<NodeReportRequest>,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let cause = self.cause_for(upf, ctx);
        let response = NodeReportResponse {
            node: self.config.name.clone(),
            cause,
            offending_element: None,
        };
        self.answer(reply, None, response, ctx);
        if cause.is_accepted() {
            ctx.emit(|| Event::NodeReport(report));
        }
    }

    /// Whether to accept a request that needs an association (TS 29.244 §5.8.3 and
    /// §8.2.1).
    pub(crate) fn cause_for(&self, upf: NodeId, ctx: &mut Ctx<'_, Self>) -> Cause {
        if self.is_associated(upf) {
            return Cause::RequestAccepted;
        }
        let cause = Cause::NoEstablishedPfcpAssociation;
        ctx.emit(|| Event::Refused(cause));
        cause
    }
}
