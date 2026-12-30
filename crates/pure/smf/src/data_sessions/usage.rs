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

use crate::{Event, NotSent, Smf, data_sessions::Stage, rules::PlaneChange};

/// What the SMF knows about counting. Nothing for sessions that nobody wants counted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Counting {
    /// By the session in the UPF that counts, until that is gone.
    meters: BTreeMap<Seid, Meter>,
    /// The same, for sessions that are not over yet.
    of_context: BTreeMap<SmContextRef, Seid>,
    /// The session of each report that the PCF has not answered.
    reports: BTreeMap<RequestId, Seid>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Meter {
    context: SmContextRef,
    policy: SmPolicyRef,
    /// What the UPF goes by, or will.
    monitoring: Option<Monitoring>,
    /// The report that the PCF has not answered.
    report: Option<RequestId>,
    /// Whether the PCF decided something newer meanwhile, which its answer may not know.
    is_outdated: bool,
    /// What was used since then.
    waiting: Vec<Used>,
    /// How many reports of the UPF have come. `None` once the UPF had to start a new rule, because it
    /// counts them anew then.
    received: Option<u32>,
    /// How many there are, once the UPF has deleted its session.
    total: Option<u32>,
    end: Option<End>,
}

impl Meter {
    /// Whether no more reports come. Only known after the end.
    fn has_all(&self) -> bool {
        self.total.is_some() && self.total == self.received
    }
}

/// The UPF is deleting its session. The PCF hears of the rest and of the end together
/// (TS 29.512 §4.2.5.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct End {
    /// Whether the UPF has said all.
    is_counted: bool,
    /// Whether the data session is over for the phone and the gNB too.
    is_over: bool,
}

impl Meter {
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

impl Smf {
    /// A UPF counts for a new session from the start.
    pub(super) fn start_counting(
        &mut self,
        (context, seid): (SmContextRef, Seid),
        policy: SmPolicyRef,
        monitoring: Option<Monitoring>,
    ) {
        let meter = Meter {
            context,
            policy,
            monitoring,
            report: None,
            is_outdated: false,
            waiting: Vec::new(),
            received: Some(0),
            total: None,
            end: None,
        };
        let counting = &mut self.data_sessions.counting;
        counting.meters.insert(seid, meter);
        counting.of_context.insert(context, seid);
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
            let key = |monitoring: Option<Monitoring>| monitoring.map(|it| it.key);
            if monitoring.is_some() && key(monitoring) < key(policy.monitoring) {
                return;
            }
            policy.monitoring = monitoring;
            self.change_counting(context, ctx);
        }
    }

    /// The PCF said on its own how to count. The answer to a report that is under way can be from before
    /// that, also if it arrives later, for example because it is a copy.
    pub(super) fn count_as_noticed(
        &mut self,
        context: SmContextRef,
        monitoring: Option<Monitoring>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.count_until(context, monitoring, ctx);
        let counting = &mut self.data_sessions.counting;
        let seid = counting.of_context.get(&context);
        if let Some(meter) = seid.and_then(|seid| counting.meters.get_mut(seid)) {
            meter.is_outdated = true;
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
        let plane = session.user_plane;
        let Some((policy, seid)) = session.policy.as_deref_mut().zip(plane) else {
            return;
        };
        if policy.has_open_gates != policy.is_stopped {
            return;
        }
        policy.has_open_gates = !policy.is_stopped;
        let change = PlaneChange::Gates {
            is_open: policy.has_open_gates,
        };
        // Otherwise the session ends with the association.
        if let Err(NotSent::Invalid(error)) = self.change_plane(seid, change, ctx) {
            ctx.emit(|| Event::NotSent(error));
        }
    }

    /// Has the UPF count as the PCF wants. While the UPF still creates the session, that has to wait,
    /// because it takes no changes yet.
    pub(super) fn change_counting(&mut self, context: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get(&context) else {
            return;
        };
        if matches!(session.stage, Stage::Creating { .. }) {
            return;
        }
        let Some(policy) = session.policy.as_deref() else {
            return;
        };
        let (reference, wanted, plane) = (policy.reference, policy.monitoring, session.user_plane);
        let counting = &self.data_sessions.counting;
        let counted = counting.of_context.get(&context).copied();
        let Some(seid) = counted.or(plane.filter(|_| wanted.is_some())) else {
            return;
        };
        if counted.is_none() {
            self.start_counting((context, seid), reference, None);
        }
        let meter = self.data_sessions.counting.meters.get(&seid);
        let Some(before) = meter.map(|meter| meter.monitoring) else {
            return;
        };
        if wanted == before {
            return;
        }
        let before = before.map(|before| before.key);
        let change = PlaneChange::Count {
            before,
            after: wanted,
        };
        match self.change_plane(seid, change, ctx) {
            Ok(()) => {
                if let Some(meter) = self.data_sessions.counting.meters.get_mut(&seid) {
                    if counted.is_some() && wanted.is_some_and(|wanted| before != Some(wanted.key))
                    {
                        meter.received = None;
                    }
                    meter.monitoring = wanted;
                }
            }
            // The session ends with the association.
            Err(NotSent::Busy | NotSent::NotAssociated | NotSent::UnknownSession) => {}
            Err(NotSent::Invalid(error)) => ctx.emit(|| Event::NotSent(error)),
        }
    }

    /// The UPF says how much was used since the last time.
    pub(crate) fn counted(
        &mut self,
        seid: Seid,
        reports: impl Iterator<Item = (UrrId, Option<VolumeMeasurement>)>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(meter) = self.data_sessions.counting.meters.get_mut(&seid) else {
            return;
        };
        let SmPolicyRef { supi, session, .. } = meter.policy;
        for (UrrId(key), volume) in reports {
            meter.received = meter.received.map(|received| received.saturating_add(1));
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
        self.report_usage(seid, ctx);
    }

    /// Tells the PCF what was used, unless it has not answered the last report yet, or hears of it with
    /// the end.
    fn report_usage(&mut self, seid: Seid, ctx: &mut Ctx<'_, Self>) {
        let Some((pcf, meter)) =
            (self.config.pcf).zip(self.data_sessions.counting.meters.get_mut(&seid))
        else {
            return;
        };
        if meter.end.is_some() || meter.report.is_some() || meter.waiting.is_empty() {
            return;
        }
        let operation = UpdateSmPolicy {
            policy: meter.policy,
            used: core::mem::take(&mut meter.waiting),
        };
        let request = |id| npcf::Message::UpdateSmPolicy(Request { id, operation }).into();
        let id = self.tell_until_answered(pcf, request, ctx);
        let counting = &mut self.data_sessions.counting;
        counting.reports.insert(id, seid);
        if let Some(meter) = counting.meters.get_mut(&seid) {
            meter.report = Some(id);
            meter.is_outdated = false;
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
        let meters = &self.data_sessions.counting.meters;
        let seid = self.data_sessions.counting.reports.get(&response.id);
        if let Some(meter) = seid.and_then(|seid| meters.get(seid)) {
            let monitoring = response.result.ok().and_then(|answer| answer.monitoring);
            let key = |monitoring: Option<Monitoring>| monitoring.map(|it| it.key);
            // A new key is newer, whatever came before.
            if !meter.is_outdated || key(monitoring) > key(meter.monitoring) {
                self.count_until(meter.context, monitoring, ctx);
            }
        }
        self.report_is_over(response.id, ctx);
    }

    /// The PCF has a report, or does not answer. The next one can follow.
    pub(super) fn report_is_over(&mut self, id: RequestId, ctx: &mut Ctx<'_, Self>) {
        let counting = &mut self.data_sessions.counting;
        let Some(seid) = counting.reports.remove(&id) else {
            return;
        };
        if let Some(meter) = counting.meters.get_mut(&seid) {
            meter.report = None;
        }
        self.report_usage(seid, ctx);
        self.tell_the_end(seid, ctx);
    }

    /// The user plane is created again elsewhere. Nobody used the first one.
    pub(super) fn forget_counting(&mut self, context: SmContextRef) {
        if let Some(seid) = self.data_sessions.counting.of_context.remove(&context) {
            self.forget_meter(seid);
        }
    }

    /// The UPFs delete what they have for a data session. What was used until then comes with the end.
    pub(super) fn count_the_rest(&mut self, context: SmContextRef) {
        let counting = &mut self.data_sessions.counting;
        let seid = counting.of_context.get(&context);
        if let Some(meter) = seid.and_then(|seid| counting.meters.get_mut(seid)) {
            meter.end.get_or_insert_default();
        }
    }

    /// The data session is over. Returns whether the PCF hears of it from here, which may be later,
    /// when the UPF has said how much was used in the end.
    pub(super) fn stop_counting(&mut self, context: SmContextRef, ctx: &mut Ctx<'_, Self>) -> bool {
        let counting = &mut self.data_sessions.counting;
        let Some(seid) = counting.of_context.remove(&context) else {
            return false;
        };
        let Some(meter) = counting.meters.get_mut(&seid) else {
            return false;
        };
        meter.end.get_or_insert_default().is_over = true;
        self.tell_the_end(seid, ctx);
        true
    }

    /// The UPF does not have the session any more.
    pub(super) fn count_ended(&mut self, seid: Seid, ctx: &mut Ctx<'_, Self>) {
        let counting = &mut self.data_sessions.counting;
        match counting.meters.get_mut(&seid).map(|meter| &mut meter.end) {
            Some(Some(end)) => {
                end.is_counted = true;
                self.tell_the_end(seid, ctx);
            }
            // Nobody asked for this, so there is no last report. The data session ends too.
            Some(meter_end) => {
                *meter_end = Some(End {
                    is_counted: true,
                    is_over: false,
                });
            }
            None => {}
        }
    }

    /// Tells the PCF, once everybody is done and it has the reports of before.
    fn tell_the_end(&mut self, seid: Seid, ctx: &mut Ctx<'_, Self>) {
        let meter = self.data_sessions.counting.meters.get(&seid);
        let is_done = meter.is_some_and(|meter| {
            let is_over = meter.end.is_some_and(|end| end.is_counted && end.is_over);
            is_over && meter.report.is_none()
        });
        if is_done && let Some(meter) = self.forget_meter(seid) {
            self.delete_policy(meter.policy, meter.waiting, ctx);
        }
    }

    fn forget_meter(&mut self, seid: Seid) -> Option<Meter> {
        let counting = &mut self.data_sessions.counting;
        let meter = counting.meters.remove(&seid)?;
        if let Some(report) = meter.report {
            counting.reports.remove(&report);
        }
        Some(meter)
    }

    /// The UPF has deleted its session, but says that it still sends reports. Its last one says how many
    /// there are, because it numbers them from 0 (TS 29.244 §5.2.2.3.1). Returns whether some are missing
    /// that the PCF should hear of.
    pub(crate) fn has_to_wait_for_reports(&mut self, seid: Seid, last: Option<u32>) -> bool {
        let Some(meter) = self.data_sessions.counting.meters.get_mut(&seid) else {
            return false;
        };
        meter.total = last.and_then(|number| number.checked_add(1));
        !meter.has_all()
    }

    /// Whether the last report came of a session that the UPF has deleted.
    pub(crate) fn has_all_reports(&self, seid: Seid) -> bool {
        let meter = self.data_sessions.counting.meters.get(&seid);
        meter.is_some_and(Meter::has_all)
    }
}
