//! The connections to other gNBs (TS 38.423 §8.4.1).
//!
//! A gNB asks for them once the AMF has accepted it, because the request has to say to which groups
//! of AMFs the gNB belongs. The answer has to say so too, so until then the gNB turns others down
//! and has them ask later. Whoever asks first sets up the connection for both. That is usually the
//! one with the lower identity, because the other one waits a moment. A request on a connection that
//! exists means that the other gNB has started anew, so no gNB has to be told that it lost the other.
//!
//! TS 38.423 has no time limit for the answer. This gNB asks again, because either message may be
//! lost, and does not give up, not even if it is refused. Until then, phones move with the help of the AMF.

use alloc::{vec, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    ngap::{CriticalityDiagnostics, PlmnSupport, ServedGuami, SupportedTa, TimeToWait},
    xnap::{
        self, AmfRegion, Cause, CauseMisc, CauseProtocol, ErrorIndication, Message as Xnap, Sender,
        TrackingAreas, XnSetupFailure, XnSetupRequest, XnSetupResponse,
    },
};
use rusty_core_node::{NodeId, TimerId};
use rusty_core_types::{Guami, collections::BTreeMap};
use serde::{Deserialize, Serialize};

use crate::{Config, Ctx, Event, Gnb, HandoverCause, Message, Neighbor, Timer, n2::duration};

/// How long another gNB may take to answer. Our choice, the same as for the AMF.
const SETUP_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the gNB waits to ask again if the connection cannot be, and the other one does not say
/// how long. Our choice. It is long, because this is usually a mistake that somebody has to correct.
const REFUSED_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the gNB with the higher identity waits for the other one to ask first. Our choice. The
/// specification does not say who asks.
const PRECEDENCE: Duration = Duration::from_secs(1);
/// The most groups of AMFs that a message can name (TS 38.423 §9.2.3.83).
const MAX_AMF_REGIONS: usize = 16;

const UNSPECIFIED: Cause = Cause::Misc(CauseMisc::Unspecified);
pub(crate) const WRONG_STATE: Cause =
    Cause::Protocol(CauseProtocol::MessageNotCompatibleWithReceiverState);

/// What the gNB knows about its connections to other gNBs.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Links {
    by_gnb: BTreeMap<NodeId, Link>,
    /// One AMF of each group to which the gNB is connected.
    amfs: Vec<Guami>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct Link {
    is_up: bool,
    /// Runs until the gNB asks for the connection again.
    timer: Option<TimerId>,
    /// Whether the other gNB has not answered yet. Without a timer, the gNB does not wait for that
    /// any more, because the other one asked too.
    is_asked: bool,
}

impl Links {
    /// Notes to which groups of AMFs the gNB belongs.
    pub(crate) fn belongs_to(&mut self, amfs: &[ServedGuami]) {
        self.amfs.clear();
        for ServedGuami { guami, .. } in amfs {
            let is_same =
                |it: &Guami| (it.plmn, it.amf.region()) == (guami.plmn, guami.amf.region());
            if self.amfs.len() < MAX_AMF_REGIONS && !self.amfs.iter().any(is_same) {
                self.amfs.push(*guami);
            }
        }
    }

    /// Whether the gNB is connected to an AMF of the same group as this one.
    pub(crate) fn belongs_to_group_of(&self, amf: &Guami) -> bool {
        let group = |it: &Guami| (it.plmn, it.amf.region());
        self.amfs.iter().any(|own| group(own) == group(amf))
    }

    fn regions(&self) -> Vec<AmfRegion> {
        let region = |guami: &Guami| AmfRegion {
            plmn: guami.plmn,
            region: guami.amf.region(),
        };
        self.amfs.iter().map(region).collect()
    }

    /// Whether the other gNB can be told something about a phone.
    pub(crate) fn is_up(&self, gnb: NodeId) -> bool {
        self.by_gnb.get(&gnb).is_some_and(|link| link.is_up)
    }

    /// Whether the gNB may ask now, because it neither waits for an answer nor has to wait before it
    /// asks (§8.4.1.3).
    fn may_ask(&self, gnb: NodeId) -> bool {
        let link = self.by_gnb.get(&gnb);
        link.is_none_or(|link| !link.is_up && link.timer.is_none())
    }

    /// Whether the answer of the other gNB changes something. If both have asked, this one decides
    /// whether they are connected (§8.4.1.4).
    fn answered(&mut self, gnb: NodeId, is_up: bool, ctx: &mut Ctx<'_>) -> bool {
        let Some(link) = self.by_gnb.get_mut(&gnb).filter(|link| link.is_asked) else {
            return false;
        };
        if let Some(timer) = link.timer.take() {
            ctx.cancel_timer(timer);
        }
        link.is_asked = false;
        link.is_up = is_up;
        true
    }
}

impl Config {
    pub(crate) fn tracking_areas(&self) -> Vec<SupportedTa> {
        vec![SupportedTa {
            tac: self.tracking_area,
            plmns: vec![PlmnSupport {
                plmn: self.plmn,
                slices: self.slices.clone(),
            }],
        }]
    }

    /// The neighbor, if this gNB may be connected to it.
    fn peer(&self, gnb: NodeId) -> Option<&Neighbor> {
        self.neighbors.get(&gnb).filter(|neighbor| neighbor.has_xn)
    }
}

/// Sends a message to another gNB. Returns whether it could be encoded.
pub(crate) fn send_xn(gnb: NodeId, message: impl Into<Xnap>, ctx: &mut Ctx<'_>) -> bool {
    match message.into().encode() {
        Ok(octets) => {
            ctx.send(gnb, Message::Xn(octets));
            true
        }
        Err(error) => {
            ctx.emit(|| Event::Unsendable(error));
            false
        }
    }
}

impl Gnb {
    /// Whether the gNB is connected to this one over Xn.
    #[must_use]
    pub fn has_xn_with(&self, gnb: NodeId) -> bool {
        self.links.is_up(gnb)
    }

    /// Phones can go from this gNB to the other one from now on. That belongs to what a gNB still knows after a
    /// failure, so it can learn it while it is off. [`Command::AddNeighbor`] then sets up Xn if it is on.
    ///
    /// [`Command::AddNeighbor`]: crate::Command::AddNeighbor
    pub fn learn_neighbor(&mut self, gnb: NodeId, neighbor: Neighbor) {
        self.config.neighbors.entry(gnb).or_insert(neighbor);
    }

    /// Whether phones can go from this gNB to the other one.
    #[must_use]
    pub fn has_neighbor(&self, gnb: NodeId) -> bool {
        self.config.neighbors.contains_key(&gnb)
    }

    /// The gNBs to which this one should be connected over Xn, but is not.
    pub fn missing_xn(&self) -> impl Iterator<Item = NodeId> {
        let neighbors = self.config.neighbors.iter();
        let peers = neighbors.filter(|(gnb, neighbor)| neighbor.has_xn && !self.has_xn_with(**gnb));
        peers.map(|(gnb, _)| *gnb)
    }

    /// Asks all neighbors for a connection that have none yet and may be asked.
    pub(crate) fn set_up_xn(&mut self, ctx: &mut Ctx<'_>) {
        let neighbors = self.config.neighbors.iter();
        let peers =
            neighbors.filter(|(gnb, neighbor)| neighbor.has_xn && self.links.may_ask(**gnb));
        let own = self.config.id;
        let peers: Vec<_> = peers
            .map(|(gnb, neighbor)| (*gnb, own < neighbor.id))
            .collect();
        for (gnb, is_first) in peers {
            if is_first {
                self.ask_for_xn(gnb, ctx);
            } else {
                self.ask_later(gnb, PRECEDENCE, ctx);
            }
        }
    }

    pub(crate) fn add_neighbor(&mut self, gnb: NodeId, neighbor: Neighbor, ctx: &mut Ctx<'_>) {
        self.learn_neighbor(gnb, neighbor);
        // Otherwise it asks once the AMF has accepted it.
        if self.is_ready() {
            self.set_up_xn(ctx);
        }
    }

    fn ask_for_xn(&mut self, gnb: NodeId, ctx: &mut Ctx<'_>) {
        // There is no association with it then (TS 38.422 §7). It asks by itself once it is on.
        if ctx.is_off(gnb) {
            return;
        }
        let request = XnSetupRequest {
            gnb: Sender(self.config.global_id()),
            tracking_areas: TrackingAreas(self.config.tracking_areas()),
            amf_regions: self.links.regions(),
        };
        send_xn(gnb, request, ctx);
        self.ask_later(gnb, SETUP_TIMEOUT, ctx);
        if let Some(link) = self.links.by_gnb.get_mut(&gnb) {
            link.is_asked = true;
        }
    }

    fn ask_later(&mut self, gnb: NodeId, delay: Duration, ctx: &mut Ctx<'_>) {
        let link = self.links.by_gnb.entry(gnb).or_default();
        let timer = ctx.set_timer(delay, Timer::XnSetup(gnb));
        if let Some(before) = link.timer.replace(timer) {
            ctx.cancel_timer(before);
        }
    }

    pub(crate) fn xn_setup_expired(&mut self, gnb: NodeId, ctx: &mut Ctx<'_>) {
        let Some(link) = self.links.by_gnb.get_mut(&gnb) else {
            return;
        };
        link.timer = None;
        // The request stays open, because a late refusal still counts (§8.4.1.4).
        if link.is_up {
            return;
        }
        let was_asked = core::mem::take(&mut link.is_asked);
        if was_asked {
            ctx.emit(|| Event::XnNotAnswered { gnb });
        }
        // Without the AMF, it goes on once that has accepted the gNB again.
        if self.is_ready() {
            self.ask_for_xn(gnb, ctx);
        }
    }

    pub(crate) fn handle_xn(&mut self, gnb: NodeId, octets: &[u8], ctx: &mut Ctx<'_>) {
        let xnap::Received { message, ignored } = match Xnap::decode(octets) {
            Ok(received) => received,
            Err(error) => {
                let answer = error.answer();
                let (refusal, not_taken) = match &answer {
                    Some(Xnap::XnSetupFailure(failure)) => (failure.cause, None),
                    Some(Xnap::HandoverPreparationFailure(failure)) => (None, failure.cause),
                    _ => (None, None),
                };
                if let Some(answer) = answer {
                    send_xn(gnb, answer, ctx);
                }
                ctx.emit(|| Event::XnUndecodable { gnb, error });
                if let Some(cause) = refusal {
                    self.turned_down(gnb, ctx);
                    ctx.emit(|| Event::XnNotSetUp { gnb, cause });
                }
                if let Some(cause) = not_taken {
                    let cause = HandoverCause::Xn(cause);
                    ctx.emit(|| Event::PhoneNotTaken { cause });
                }
                return;
            }
        };
        match message {
            Xnap::XnSetupRequest(request) => self.xn_requested(gnb, &request, ignored, ctx),
            Xnap::XnSetupResponse(response) => {
                let is_right = self.is_named(gnb, response.gnb);
                let was_up = self.links.is_up(gnb);
                if !self.links.answered(gnb, is_right, ctx) {
                    ctx.emit(|| Event::Unexpected { from: gnb });
                } else if !is_right {
                    // The specification does not say what to do. A connection to somebody else is of
                    // no use.
                    self.ask_later(gnb, REFUSED_TIMEOUT, ctx);
                    ctx.emit(|| Event::XnNotSetUp {
                        gnb,
                        cause: UNSPECIFIED,
                    });
                } else if !was_up {
                    ctx.emit(|| Event::XnSetUp { gnb });
                }
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::XnSetupFailure(failure) => {
                if self.links.answered(gnb, false, ctx) {
                    self.xn_refused(gnb, &failure, ctx);
                } else {
                    ctx.emit(|| Event::Unexpected { from: gnb });
                }
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::ErrorIndication(error) => ctx.emit(|| Event::ReportedByGnb {
                gnb,
                cause: error.cause,
            }),
            Xnap::HandoverRequest(request) => self.expect_over_xn(gnb, request, ignored, ctx),
            Xnap::HandoverRequestAcknowledge(answer) => {
                self.taken_over_xn(gnb, &answer, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::HandoverPreparationFailure(failure) => {
                self.refused_over_xn(gnb, &failure, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::HandoverCancel(cancel) => {
                self.cancelled_over_xn(gnb, &cancel, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::UeContextRelease(release) => {
                self.phone_moved(gnb, &release, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::RetrieveUeContextRequest(it) => self.give_away(gnb, &it, ignored, ctx),
            Xnap::RetrieveUeContextResponse(it) => {
                self.fetched(gnb, it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::RetrieveUeContextFailure(it) => {
                self.not_fetched(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::XnUAddressIndication(it) => {
                if self.guests.uses(it.source_id) {
                    self.note_addresses(gnb, &it, ctx);
                } else {
                    self.follow(gnb, &it, ctx);
                }
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::RanPaging(it) => {
                self.call_visitor(&it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            message => self.handle_two_gnbs(gnb, message, ignored, ctx),
        }
    }

    /// Handles a message about a phone that uses two gNBs.
    fn handle_two_gnbs(
        &mut self,
        gnb: NodeId,
        message: Xnap,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        match message {
            Xnap::SNodeAdditionRequest(it) => self.expect_guest(gnb, it, ignored, ctx),
            Xnap::SNodeModificationRequest(it) => self.change_guest(gnb, it, ignored, ctx),
            Xnap::SNodeReleaseRequest(it) => self.release_guest(gnb, &it, ignored, ctx),
            Xnap::SNodeReconfigurationComplete(it) => {
                self.guest_told(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeModificationConfirm(it) => {
                self.taken_back(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeModificationRefuse(it) => {
                self.not_taken_back(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeReleaseConfirm(it) => {
                self.may_stop(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeChangeConfirm(it) => {
                self.succeeded(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeChangeRefuse(it) => {
                self.not_succeeded(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeAdditionRequestAcknowledge(it) => {
                self.second_joins(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeAdditionRequestReject(it) => {
                self.second_refuses(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeModificationRequestAcknowledge(it) => {
                self.second_changed(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeModificationRequestReject(it) => {
                self.second_unchanged(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeModificationRequired(it) => {
                self.second_gives_back(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeReleaseRequestAcknowledge(it) => {
                self.second_stopped(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeReleaseRequired(it) => {
                self.second_stops(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::SNodeChangeRequired(it) => {
                self.second_wants_successor(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            Xnap::ActivityNotification(it) => {
                self.second_reports(gnb, &it, ctx);
                report_ignored(gnb, ignored, ctx);
            }
            _ => ctx.emit(|| Event::Unexpected { from: gnb }),
        }
    }

    /// Whether the neighbor is who it says.
    fn is_named(&self, gnb: NodeId, Sender(name): Sender) -> bool {
        let peer = self.config.peer(gnb);
        peer.is_some_and(|peer| peer.target().gnb == name)
    }

    fn xn_requested(
        &mut self,
        gnb: NodeId,
        request: &XnSetupRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let amf_regions = self.links.regions();
        // §8.4.1.3 leaves the causes to us.
        let refusal = if !self.is_named(gnb, request.gnb) {
            self.turned_down(gnb, ctx);
            Some((UNSPECIFIED, None))
        } else if amf_regions.is_empty() {
            Some((WRONG_STATE, Some(TimeToWait::Seconds10)))
        } else {
            None
        };
        if let Some((cause, time_to_wait)) = refusal {
            let failure = XnSetupFailure {
                cause: Some(cause),
                time_to_wait,
                diagnostics: ignored,
            };
            send_xn(gnb, failure, ctx);
            ctx.emit(|| Event::XnNotSetUp { gnb, cause });
            return;
        }
        let response = XnSetupResponse {
            gnb: Sender(self.config.global_id()),
            tracking_areas: TrackingAreas(self.config.tracking_areas()),
            diagnostics: ignored,
            amf_regions: Some(amf_regions),
        };
        send_xn(gnb, response, ctx);
        let link = self.links.by_gnb.entry(gnb).or_default();
        // If both ask at the same time, the connection is only set up once.
        let is_awaited = link.is_asked && link.timer.is_some();
        let is_new = !link.is_up || !is_awaited;
        link.is_up = true;
        if !is_awaited {
            // One that started anew does not answer any more.
            link.is_asked = false;
            if let Some(timer) = link.timer.take() {
                ctx.cancel_timer(timer);
            }
        }
        self.forget_those_from(gnb, ctx);
        self.forget_guests_from(gnb, ctx);
        self.forget_second_at(gnb, ctx);
        if is_new {
            ctx.emit(|| Event::XnSetUp { gnb });
        }
    }

    /// The other gNB gets a refusal, so there is no connection, whatever it answers to a request
    /// that is still open (§8.4.1.4). This gNB asks again later.
    fn turned_down(&mut self, gnb: NodeId, ctx: &mut Ctx<'_>) {
        if self.config.peer(gnb).is_some() {
            self.ask_later(gnb, REFUSED_TIMEOUT, ctx);
        }
        if let Some(link) = self.links.by_gnb.get_mut(&gnb) {
            link.is_up = false;
            link.is_asked = false;
        }
    }

    /// There is no connection, even if the other gNB has asked too (§8.4.1.4). Asks again, but not
    /// before the other one allows it (§8.4.1.3).
    fn xn_refused(&mut self, gnb: NodeId, failure: &XnSetupFailure, ctx: &mut Ctx<'_>) {
        let wanted = failure.time_to_wait.and_then(duration);
        let retry_after = wanted.unwrap_or(REFUSED_TIMEOUT);
        self.ask_later(gnb, retry_after, ctx);
        ctx.emit(|| Event::XnRefused {
            gnb,
            cause: failure.cause,
            retry_after,
        });
    }
}

/// Tells another gNB about elements that were ignored, if it wants to know and the message has no
/// answer that could say so (TS 38.413 §10.3.4.2).
fn report_ignored(gnb: NodeId, ignored: Option<CriticalityDiagnostics>, ctx: &mut Ctx<'_>) {
    if ignored.is_some() {
        let cause = Cause::Protocol(CauseProtocol::AbstractSyntaxErrorIgnoreAndNotify);
        let error = ErrorIndication {
            source_id: None,
            target_id: None,
            cause: Some(cause),
            diagnostics: ignored,
        };
        send_xn(gnb, error, ctx);
    }
}
