//! Has the UPF count what a session uses, and tells the PCF
//! (TS 29.512 §4.2.4.10 and §4.2.6.5.3).
//!
//! The PCF gives a threshold. Each time that so much was used, the UPF reports it, and the SMF passes
//! it on at once. So the SMF keeps no sums, and only what the UPF has not reported yet is lost if one
//! of them starts again. The UPF goes on counting meanwhile, for the next report.
//!
//! No report to the PCF is lost with a message, and none can count twice: for each session, one is under
//! way at a time. The SMF repeats it until it is answered, and what is reported meanwhile goes with the
//! next one, or with the end. The PCF can recognize a copy by its number.
//!
//! The PCF names what is counted together with a key, and the UPF has a rule for each. If the key
//! changes, for example because a new month begins, the old rule ends with a last report. So it is
//! always clear what was used before.
//!
//! The PCF says how to count in a notice and in the answer to a report, and these can cross. Only the
//! latest decision counts, by the number that the PCF gave it. Otherwise the UPF could go back to a
//! threshold from before a report, and the phone would get more than it has.
//!
//! If some packets leave the network before the end of the session, the UPF there counts them, and only
//! them. The PCF hears of the whole session (TS 23.501 §5.8.2.6.3), so the SMF adds up what the UPFs
//! report at the same time.
//!
//! The rule for this does not name the gNB. So a handover or a sleep changes nothing about it.

use alloc::{collections::BTreeMap, vec::Vec};

use rusty_core_codec::{
    pfcp::{Seid, UrrId, VolumeMeasurement},
    sbi::{
        Request, RequestId, ResponseTo,
        npcf::{self, Monitoring, SmPolicyRef, UpdateSmPolicy, Used},
        nsmf::SmContextRef,
    },
};
use rusty_core_node::{Ctx, NodeId};
use serde::{Deserialize, Serialize};

use crate::{
    Event, NotSent, Smf,
    data_sessions::Stage,
    rules::{Counted, PlaneChange},
};

/// What the SMF knows about counting. Nothing for sessions that nobody wants counted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Counting {
    /// By the data session, until all that it had in UPFs is gone.
    meters: BTreeMap<SmContextRef, Meter>,
    /// The data session of each session in a UPF that counts.
    of_plane: BTreeMap<Seid, SmContextRef>,
    /// The same for each report that the PCF has not answered.
    reports: BTreeMap<RequestId, SmContextRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Meter {
    policy: SmPolicyRef,
    /// The UPFs that count: the one at the end of the session, and those where some packets leave
    /// before that.
    planes: Vec<Plane>,
    /// The report that the PCF has not answered.
    report: Option<RequestId>,
    /// What was used since then.
    waiting: Vec<Used>,
    /// Whether the UPFs are deleting their sessions. The PCF hears of the rest and of the end together
    /// (TS 29.512 §4.2.5.3).
    is_ending: bool,
    /// Whether the data session is over for the phone and the gNB too.
    is_over: bool,
}

/// What counts in a UPF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Plane {
    seid: Seid,
    /// What the UPF goes by, or will.
    monitoring: Option<Monitoring>,
    /// How many reports of the UPF have come. `None` once the UPF had to start a new rule, because it
    /// counts them anew then.
    received: Option<u32>,
    /// How many there are, once the UPF has deleted its session.
    total: Option<u32>,
    /// Whether the UPF has said all.
    is_done: bool,
}

impl Plane {
    const fn new(seid: Seid, monitoring: Option<Monitoring>) -> Self {
        Self {
            seid,
            monitoring,
            received: Some(0),
            total: None,
            is_done: false,
        }
    }

    /// Whether no more reports come. Only known after the end.
    fn has_all(&self) -> bool {
        self.total.is_some() && self.total == self.received
    }
}

impl Counting {
    fn of_plane(&mut self, seid: Seid) -> Option<&mut Meter> {
        self.meters.get_mut(self.of_plane.get(&seid)?)
    }

    fn plane(&mut self, seid: Seid) -> Option<&mut Plane> {
        let mut planes = self.of_plane(seid)?.planes.iter_mut();
        planes.find(|plane| plane.seid == seid)
    }

    /// Another UPF counts for a data session.
    fn add_plane(&mut self, (id, policy): (SmContextRef, SmPolicyRef), plane: Plane) {
        self.of_plane.insert(plane.seid, id);
        let meter = self.meters.entry(id).or_insert_with(|| Meter::new(policy));
        meter.planes.push(plane);
    }
}

impl Meter {
    const fn new(policy: SmPolicyRef) -> Self {
        Self {
            policy,
            planes: Vec::new(),
            report: None,
            waiting: Vec::new(),
            is_ending: false,
            is_over: false,
        }
    }

    /// Adds what a UPF reported under a key.
    fn add(&mut self, used: Used) {
        let known = self.waiting.iter_mut().find(|known| known.key == used.key);
        let Some(known) = known else {
            return self.waiting.push(used);
        };
        known.uplink = known.uplink.saturating_add(used.uplink);
        known.downlink = known.downlink.saturating_add(used.downlink);
    }
}

/// What each of several UPFs goes by, so that together they do not count much more than the threshold
/// before one of them reports it.
fn share(monitoring: Monitoring, upfs: usize) -> Monitoring {
    let upfs = u64::try_from(upfs).unwrap_or(u64::MAX).max(1);
    Monitoring {
        threshold: monitoring.threshold.div_ceil(upfs),
        ..monitoring
    }
}

impl Smf {
    /// A UPF counts for a new session from the start.
    pub(super) fn start_counting(
        &mut self,
        (context, seid): (SmContextRef, Seid),
        policy: SmPolicyRef,
        monitoring: Option<Monitoring>,
    ) {
        let plane = Plane::new(seid, monitoring);
        let counting = &mut self.data_sessions.counting;
        counting.add_plane((context, policy), plane);
    }

    /// The PCF wants to hear when so much was used, or nothing any more. What it said before that can
    /// arrive after it, and then does not count.
    pub(super) fn count_until(
        &mut self,
        context: SmContextRef,
        monitoring: Option<Monitoring>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get_mut(&context);
        let policy = session.and_then(|session| session.policy.as_deref_mut());
        if let Some(policy) = policy {
            let number = |monitoring: Option<Monitoring>| monitoring.map(|it| it.number);
            if monitoring.is_some() && number(monitoring) <= number(policy.monitoring) {
                return;
            }
            policy.monitoring = monitoring;
            self.change_counting(context, ctx);
        }
    }

    /// Opens or closes the gates in the UPF, as the PCF wants. The phone and the gNB do not hear of
    /// that, so it holds at once, also while the phone sleeps. As with
    /// [`change_counting`](Self::change_counting), the UPF must have the session first.
    pub(super) fn change_gates(&mut self, context: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get_mut(&context) else {
            return;
        };
        if matches!(session.stage, Stage::Creating { .. }) {
            return;
        }
        let Some(policy) = session.policy.as_deref_mut() else {
            return;
        };
        if policy.has_open_gates != policy.is_stopped {
            return;
        }
        policy.has_open_gates = !policy.is_stopped;
        let is_open = policy.has_open_gates;
        for seid in self.limiting(context) {
            // Otherwise the session ends with the association.
            let change = PlaneChange::Gates { is_open };
            if let Err(NotSent::Invalid(error)) = self.change_plane(seid, change, ctx) {
                ctx.emit(|| Event::NotSent(error));
            }
        }
    }

    /// Has the UPFs count as the PCF wants. While they still create the session, that has to wait,
    /// because they take no changes yet.
    pub(super) fn change_counting(&mut self, context: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get(&context) else {
            return;
        };
        if matches!(session.stage, Stage::Creating { .. }) {
            return;
        }
        let anchor = session.anchor();
        let Some((policy, wanted)) = self.wanted_counting(context) else {
            return;
        };
        for seid in self.limiting(context) {
            let counting = &mut self.data_sessions.counting;
            let known = counting.plane(seid).map(|plane| plane.monitoring);
            let before = known.flatten();
            let rule = |monitoring: Option<Monitoring>| monitoring.map(|it| (it.key, it.threshold));
            if rule(wanted) == rule(before) {
                continue;
            }
            if known.is_none() {
                counting.add_plane((context, policy), Plane::new(seid, None));
            }
            let before = before.map(|before| before.key);
            let of = if anchor == Some(seid) {
                Counted::All
            } else {
                self.counted_on_the_way(context, seid)
            };
            let change = PlaneChange::Count {
                before,
                after: wanted,
                of,
            };
            match self.change_plane(seid, change, ctx) {
                Ok(()) => {
                    if let Some(plane) = self.data_sessions.counting.plane(seid) {
                        let is_new = wanted.is_some_and(|wanted| before != Some(wanted.key));
                        if known.is_some() && is_new {
                            plane.received = None;
                        }
                        plane.monitoring = wanted;
                    }
                }
                // The session ends with the association.
                Err(NotSent::Busy | NotSent::NotAssociated | NotSent::UnknownSession) => {}
                Err(NotSent::Invalid(error)) => ctx.emit(|| Event::NotSent(error)),
            }
        }
    }

    /// How each UPF of a session should count, if it should.
    fn wanted_counting(&self, id: SmContextRef) -> Option<(SmPolicyRef, Option<Monitoring>)> {
        let policy = self.data_sessions.contexts.get(&id)?.policy.as_deref()?;
        let upfs = self.limiting(id).count();
        let monitoring = policy.monitoring.map(|all| share(all, upfs));
        Some((policy.reference, monitoring))
    }

    /// How a UPF on the way counts packets that leave there from now on. If it did not count yet, it
    /// needs a rule for this.
    pub(super) fn count_on_the_way(&mut self, id: SmContextRef, seid: Seid) -> Option<Monitoring> {
        if let Some(plane) = self.data_sessions.counting.plane(seid) {
            return plane.monitoring;
        }
        let (policy, wanted) = self.wanted_counting(id)?;
        wanted?;
        self.start_counting((id, seid), policy, wanted);
        wanted
    }

    /// The UPF says how much was used since the last time.
    pub(crate) fn counted(
        &mut self,
        seid: Seid,
        reports: impl Iterator<Item = (UrrId, Option<VolumeMeasurement>)>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let counting = &mut self.data_sessions.counting;
        let Some(&context) = counting.of_plane.get(&seid) else {
            return;
        };
        let Some(meter) = counting.meters.get_mut(&context) else {
            return;
        };
        let SmPolicyRef { supi, session, .. } = meter.policy;
        for (UrrId(key), volume) in reports {
            let mut planes = meter.planes.iter_mut();
            if let Some(plane) = planes.find(|plane| plane.seid == seid) {
                plane.received = plane.received.map(|received| received.saturating_add(1));
            }
            // It only leaves out what is not known.
            let octets = volume.unwrap_or_default().octets;
            let used = Used {
                key,
                uplink: octets.uplink.unwrap_or_default(),
                downlink: octets.downlink.unwrap_or_default(),
            };
            if used.total() == 0 {
                continue;
            }
            meter.add(used);
            ctx.emit(|| Event::DataUsed {
                supi,
                session,
                uplink: used.uplink,
                downlink: used.downlink,
            });
        }
        self.report_usage(context, ctx);
    }

    /// Tells the PCF what was used, unless it has not answered the last report yet, or hears of it with
    /// the end.
    fn report_usage(&mut self, context: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let Some((pcf, meter)) =
            (self.config.pcf).zip(self.data_sessions.counting.meters.get_mut(&context))
        else {
            return;
        };
        if meter.is_ending || meter.report.is_some() || meter.waiting.is_empty() {
            return;
        }
        let operation = UpdateSmPolicy {
            policy: meter.policy,
            used: core::mem::take(&mut meter.waiting),
            failed: None,
        };
        let request = |id| npcf::Message::UpdateSmPolicy(Request { id, operation }).into();
        let id = self.tell_until_answered(pcf, request, ctx);
        let counting = &mut self.data_sessions.counting;
        counting.reports.insert(id, context);
        if let Some(meter) = counting.meters.get_mut(&context) {
            meter.report = Some(id);
        }
    }

    /// The PCF says how it goes on after a report. Without a threshold, it wants no more of them, and
    /// also if it does not know the session.
    pub(super) fn report_answered(
        &mut self,
        from: NodeId,
        response: &ResponseTo<UpdateSmPolicy>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.was_answered(from, response.id, ctx);
        let counting = &self.data_sessions.counting;
        let context = counting.reports.get(&response.id).copied();
        if let Some(context) = context {
            let monitoring = response.result.ok().and_then(|answer| answer.monitoring);
            self.count_until(context, monitoring, ctx);
        }
        self.report_is_over(response.id, ctx);
    }

    /// The PCF has a report, or does not answer. The next one can follow.
    pub(super) fn report_is_over(&mut self, id: RequestId, ctx: &mut Ctx<'_, Self>) {
        let counting = &mut self.data_sessions.counting;
        let Some(context) = counting.reports.remove(&id) else {
            return;
        };
        if let Some(meter) = counting.meters.get_mut(&context) {
            meter.report = None;
        }
        self.report_usage(context, ctx);
        self.tell_the_end(context, ctx);
    }

    /// The user plane is created again elsewhere. Nobody used the first one.
    pub(super) fn forget_counting(&mut self, context: SmContextRef) {
        self.forget_meter(context);
    }

    /// The UPFs delete what they have for a data session. What was used until then comes with the end.
    pub(super) fn count_the_rest(&mut self, context: SmContextRef) {
        if let Some(meter) = self.data_sessions.counting.meters.get_mut(&context) {
            meter.is_ending = true;
        }
    }

    /// The data session is over. Returns whether the PCF hears of it from here, which may be later,
    /// when the UPFs have said how much was used in the end.
    pub(super) fn stop_counting(&mut self, context: SmContextRef, ctx: &mut Ctx<'_, Self>) -> bool {
        let Some(meter) = self.data_sessions.counting.meters.get_mut(&context) else {
            return false;
        };
        meter.is_ending = true;
        meter.is_over = true;
        self.tell_the_end(context, ctx);
        true
    }

    /// The UPF does not have the session any more. If nobody asked for this, there is no last report,
    /// and the data session ends too.
    pub(super) fn count_ended(&mut self, seid: Seid, ctx: &mut Ctx<'_, Self>) {
        let counting = &mut self.data_sessions.counting;
        if let Some(plane) = counting.plane(seid) {
            plane.is_done = true;
        }
        if let Some(meter) = counting.of_plane(seid) {
            meter.is_ending = true;
        }
        if let Some(context) = counting.of_plane.remove(&seid) {
            self.tell_the_end(context, ctx);
        }
    }

    /// Tells the PCF, once everybody is done and it has the reports of before.
    fn tell_the_end(&mut self, context: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let meter = self.data_sessions.counting.meters.get(&context);
        let is_done = meter.is_some_and(|meter| {
            let is_counted = meter.planes.iter().all(|plane| plane.is_done);
            is_counted && meter.is_over && meter.report.is_none()
        });
        if is_done && let Some(meter) = self.forget_meter(context) {
            self.delete_policy(meter.policy, meter.waiting, ctx);
        }
    }

    fn forget_meter(&mut self, context: SmContextRef) -> Option<Meter> {
        let counting = &mut self.data_sessions.counting;
        let meter = counting.meters.remove(&context)?;
        for plane in &meter.planes {
            counting.of_plane.remove(&plane.seid);
        }
        if let Some(report) = meter.report {
            counting.reports.remove(&report);
        }
        Some(meter)
    }

    /// The UPF has deleted its session, but says that it still sends reports. Its last one says how many
    /// there are, because it numbers them from 0 (TS 29.244 §5.2.2.3.1). Returns whether some are missing
    /// that the PCF should hear of.
    pub(crate) fn has_to_wait_for_reports(&mut self, seid: Seid, last: Option<u32>) -> bool {
        let Some(plane) = self.data_sessions.counting.plane(seid) else {
            return false;
        };
        plane.total = last.and_then(|number| number.checked_add(1));
        !plane.has_all()
    }

    /// Whether the last report came of a session that the UPF has deleted.
    pub(crate) fn has_all_reports(&mut self, seid: Seid) -> bool {
        let plane = self.data_sessions.counting.plane(seid);
        plane.is_some_and(|plane| plane.has_all())
    }
}
