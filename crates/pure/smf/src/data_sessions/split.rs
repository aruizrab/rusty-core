//! Has some packets of a session leave the network at a UPF on its way, instead of the one at its end
//! (TS 23.501 §5.6.4.2, TS 29.512 §4.2.6.2.6.2).
//!
//! The PCF names the packets and the place. If the UPF there is on the way already, it becomes the
//! uplink classifier and another anchor in one, so only this UPF needs new rules (TS 23.502 §4.3.5.4,
//! notes 1 to 3). The phone, the gNB and the other UPFs notice nothing. A UPF that is not on the way
//! is not put there (#885).

use alloc::{boxed::Box, collections::BTreeMap, vec::Vec};

use rusty_core_codec::{
    ngap::{self, SetupRequestTransfer},
    pfcp::Seid,
    sbi::{
        Request,
        npcf::{self, Dnai, FailureCode, SteeringRule, UpdateSmPolicy},
        nsmf::SmContextRef,
    },
};
use rusty_core_node::Ctx;
use serde::{Deserialize, Serialize};

use super::{DataSession, UserPlane, chain::Chain, modification::Policy};
use crate::{
    Event, NotSent, NotSplit, Smf,
    rules::{PlaneChange, ShortWay},
};

/// What the PCF wants for a session, and what its UPFs do. Sessions without all this have none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Split {
    /// Which packets the PCF wants to leave elsewhere.
    rule: Option<Box<SteeringRule>>,
    /// Whether that is still to be done.
    is_new: bool,
    /// What the session has in the UPF where packets leave now.
    at: Option<Seid>,
    /// The same for all UPFs that also take packets for the phone from the data network. They still do
    /// so after the split has ended, for the answers that are on their way then.
    receiving: Vec<Seid>,
}

/// The splits of all sessions that have one.
pub(super) type Splits = BTreeMap<SmContextRef, Split>;

impl Smf {
    /// The PCF says which packets of a session leave elsewhere from now on. [`Smf::change_split`] does
    /// it.
    pub(super) fn want_split(&mut self, id: SmContextRef, rule: Option<Box<SteeringRule>>) {
        let splits = &mut self.data_sessions.splits;
        if rule.is_none() && !splits.contains_key(&id) {
            return;
        }
        let split = splits.entry(id).or_default();
        if split.rule != rule {
            split.rule = rule;
            split.is_new = true;
        }
    }

    /// Has the UPFs do what the PCF wants. That waits while the session is still being set up or goes to
    /// another gNB. A UPF makes one change after the other, and the tunnel to the gNB comes first, or
    /// packets for the phone get lost.
    pub(super) fn change_split(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        let (supi, number) = (session.supi, session.session);
        if !session.stage.is_settled() {
            return;
        }
        let Some(split) = self.data_sessions.splits.get_mut(&id) else {
            return;
        };
        if !core::mem::take(&mut split.is_new) {
            return;
        }
        let (rule, before) = (split.rule.clone(), split.at.take());
        // A new rule is another step of the scenario, which begins when the one before is over. So the
        // old one ends also if the new one cannot be done. If the PCF only changed a rule, it would stay
        // (TS 29.512 §4.2.4.15).
        if let Some(seid) = before {
            self.change_way(seid, PlaneChange::EndSplit, ctx);
        }
        let Some(rule) = rule else {
            if before.is_some() {
                ctx.emit(|| Event::TrafficJoined {
                    supi,
                    session: number,
                });
            }
            return;
        };
        match self.short_way(id, *rule) {
            Ok((seid, way)) => {
                if let Some(split) = self.data_sessions.splits.get_mut(&id) {
                    split.at = Some(seid);
                    if way.is_first() {
                        split.receiving.push(seid);
                    }
                }
                let upf = self.sessions.get(&seid).map(|session| session.upf);
                self.change_way(seid, PlaneChange::Split(Box::new(way)), ctx);
                if let Some(upf) = upf {
                    ctx.emit(|| Event::TrafficSplit {
                        supi,
                        session: number,
                        upf,
                    });
                }
            }
            Err(reason) => {
                ctx.emit(|| Event::TrafficNotSplit {
                    supi,
                    session: number,
                    reason,
                });
                self.report_no_way(id, ctx);
            }
        }
    }

    fn change_way(&mut self, seid: Seid, change: PlaneChange, ctx: &mut Ctx<'_, Self>) {
        // Otherwise the session ends with the association.
        if let Err(NotSent::Invalid(error)) = self.change_plane(seid, change, ctx) {
            ctx.emit(|| Event::NotSent(error));
        }
    }

    /// Finds the UPF of a session where packets can leave, and what it needs for that.
    fn short_way(
        &self,
        id: SmContextRef,
        rule: SteeringRule,
    ) -> Result<(Seid, ShortWay), NotSplit> {
        let SteeringRule { flows, place } = rule;
        let (seid, uplink) = self.on_the_way(id, &place)?;
        let session = self.data_sessions.contexts.get(&id);
        let session = session.ok_or(NotSplit::NotOnTheWay)?;
        let plane = session.anchor();
        let plane = plane.and_then(|anchor| self.data_sessions.user_planes.get(&anchor));
        let addresses = plane.and_then(UserPlane::addresses);
        let split = self.data_sessions.splits.get(&id);
        let is_first = split.is_none_or(|split| !split.receiving.contains(&seid));
        let ambr = session.policy.as_deref().map(Policy::ambr);
        let way = addresses.zip(ambr).and_then(|(addresses, ambr)| {
            ShortWay::new(
                uplink,
                addresses,
                &session.dnn,
                flows,
                is_first.then_some(ambr),
            )
        });
        // Every open session that a PCF decides about has all this.
        way.map(|way| (seid, way)).ok_or(NotSplit::NotOnTheWay)
    }

    /// What a session has in the UPF at this place, and the tunnel there for packets of the phone.
    fn on_the_way(&self, id: SmContextRef, place: &Dnai) -> Result<(Seid, ngap::Tunnel), NotSplit> {
        let upf = self.config.places.get(place);
        let upf = *upf.ok_or(NotSplit::UnknownPlace)?;
        let is_there = |seid: Seid| {
            let session = self.sessions.get(&seid);
            session.is_some_and(|session| session.upf == upf)
        };
        let session = self.data_sessions.contexts.get(&id);
        let session = session.ok_or(NotSplit::NotOnTheWay)?;
        if session.anchor().is_some_and(is_there) {
            return Err(NotSplit::LeavesThere);
        }
        let mut found = session.planes().filter(|&(seid, _)| is_there(seid));
        found.next().ok_or(NotSplit::NotOnTheWay)
    }

    /// Tells the PCF that its rule has no effect here (TS 29.512 §4.2.4.15).
    fn report_no_way(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        let policy = session.and_then(|session| session.policy.as_deref());
        let Some((pcf, policy)) = self.config.pcf.zip(policy) else {
            return;
        };
        let operation = UpdateSmPolicy {
            policy: policy.reference,
            used: None,
            failed: Some(FailureCode::DnaiSteeringError),
        };
        let request = |id| npcf::Message::UpdateSmPolicy(Request { id, operation }).into();
        self.tell(pcf, request, ctx);
    }

    /// The UPFs that keep to the limits of a session: the one at its end, and those where some of its
    /// packets leave (TS 23.501 §5.7.1.8).
    pub(super) fn limiting(&self, id: SmContextRef) -> impl Iterator<Item = Seid> + use<> {
        let session = self.data_sessions.contexts.get(&id);
        let split = self.data_sessions.splits.get(&id);
        let others = split.map(|split| split.receiving.clone());
        let anchor = session.and_then(DataSession::anchor);
        anchor.into_iter().chain(others.unwrap_or_default())
    }
}

impl DataSession {
    /// What the session has in each UPF but the one at its end, with the tunnel there for packets of
    /// the phone.
    fn planes(&self) -> impl Iterator<Item = (Seid, ngap::Tunnel)> {
        let for_gnb = self.for_gnb.as_ref();
        let for_gnb = for_gnb.and_then(|transfer| SetupRequestTransfer::decode(&transfer.0).ok());
        let first = self.user_plane.zip(for_gnb.map(|request| request.uplink));
        let chain = self.chain.as_deref();
        let between = chain.into_iter().flat_map(Chain::between);
        first.into_iter().chain(between)
    }
}
