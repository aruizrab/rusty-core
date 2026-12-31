//! Has the UPF count what a session uses, and tells the PCF
//! (TS 29.512 §4.2.4.10 and §4.2.6.5.3) or, if the phone pays, the CHF (see `charging.rs`).
//!
//! The PCF gives a threshold. Each time that so much was used, the UPF reports it, and the SMF passes
//! it on at once. So the SMF keeps no sums, and only what the UPF has not reported yet is lost if one
//! of them starts again. The UPF goes on counting meanwhile, for the next report.
//!
//! No report to the PCF is lost with a message, and none can count twice: for each session, one is under
//! way at a time. The SMF repeats it until it is answered, and what is reported meanwhile goes with the
//! next one, or with the end. The PCF can recognize a copy by its number.
//!
//! The UPF repeats a report until the SMF answers, which can be after the SMF has forgotten its first
//! answer. So it knows by their numbers which ones it has ([`Numbers`]).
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
        nchf::ChargingRef,
        npcf::{self, Monitoring, SmPolicyRef, UpdateSmPolicy, Used},
        nsmf::SmContextRef,
    },
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{PduSessionId, Supi};
use serde::{Deserialize, Serialize};

use super::{DataSession, Stage};
use crate::{
    Event, NotSent, Smf,
    rules::{Count, PlaneChange},
};

/// What the SMF knows about counting. Nothing for sessions that nobody wants counted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Counting {
    /// By the session in the UPF that counts, until that is gone.
    meters: BTreeMap<Seid, Meter>,
    /// The same, for sessions that are not over yet.
    of_context: BTreeMap<SmContextRef, Seid>,
    /// The session of each report that has no answer.
    reports: BTreeMap<RequestId, Seid>,
}

/// Who hears what a session used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Listener {
    /// It limits how much data there is.
    Pcf(SmPolicyRef),
    /// It charges for it.
    Chf(ChargingRef, PduSessionId),
}

impl Listener {
    const fn session(self) -> (Supi, PduSessionId) {
        match self {
            Self::Pcf(policy) => (policy.supi, policy.session),
            Self::Chf(charging, session) => (charging.supi, session),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Meter {
    context: SmContextRef,
    listener: Listener,
    /// What the UPF goes by, or will.
    count: Option<Count>,
    /// The report that has no answer.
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
    /// Which reports have come.
    rules: Rules,
    end: Option<End>,
}

/// The numbers of the reports of one rule, which count from 0 (TS 29.244 §5.2.2.3.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Numbers {
    rule: u32,
    /// The one after the highest that has come.
    next: u32,
    /// Lower ones that have not come.
    missing: Vec<u32>,
    /// Whether there was a rule with the same name before. Then a number can stand for two reports.
    is_ambiguous: bool,
}

/// How far a report of a rule can be behind the newest one. Many more than are on the way at a time.
const MOST_BEHIND: u32 = 64;
/// Of how many rules of a session the SMF knows the numbers. A new one begins with each period.
const MOST_RULES: usize = 4;

impl Numbers {
    /// Whether this one has not come before.
    fn is_new(&mut self, number: u32) -> bool {
        if self.is_ambiguous {
            return true;
        }
        if number < self.next {
            let known = self.missing.iter().position(|&it| it == number);
            return known.map(|at| self.missing.swap_remove(at)).is_some();
        }
        let oldest = number.saturating_sub(MOST_BEHIND);
        self.missing.retain(|&it| it >= oldest);
        self.missing.extend(self.next.max(oldest)..number);
        self.next = number.saturating_add(1);
        true
    }
}

/// The last rules of a session, from old to new.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Rules(Vec<Numbers>);

impl Rules {
    /// The UPF gets a new rule with this name.
    fn begin(&mut self, rule: u32) {
        if let Some(known) = self.0.iter_mut().find(|known| known.rule == rule) {
            known.is_ambiguous = true;
            return;
        }
        if self.0.len() == MOST_RULES {
            self.0.remove(0);
        }
        self.0.push(Numbers {
            rule,
            next: 0,
            missing: Vec::new(),
            is_ambiguous: false,
        });
    }

    /// Whether this report of a rule has not come before.
    fn is_new(&mut self, rule: u32, number: u32) -> bool {
        let known = self.0.iter_mut().find(|known| known.rule == rule);
        known.is_none_or(|known| known.is_new(number))
    }
}

impl Meter {
    /// Whether no more reports come. Only known after the end.
    fn has_all(&self) -> bool {
        self.total.is_some() && self.total == self.received
    }
}

/// The UPF is deleting its session. The PCF or the CHF hears of the rest and of the end together
/// (TS 29.512 §4.2.5.3, TS 32.290 §6.2.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct End {
    /// Whether the UPF has said all.
    is_counted: bool,
    /// Whether the data session is over for the phone and the gNB too.
    is_over: bool,
}

impl Meter {
    /// How many octets wait to be reported.
    fn waiting(&self) -> u64 {
        let used = self.waiting.iter().map(|used| used.total());
        used.fold(0, u64::saturating_add)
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

impl Smf {
    /// A UPF counts for a new session from the start.
    pub(super) fn start_counting(
        &mut self,
        (context, seid): (SmContextRef, Seid),
        listener: Listener,
        count: Option<Count>,
    ) {
        let mut meter = Meter {
            context,
            listener,
            count,
            report: None,
            is_outdated: false,
            waiting: Vec::new(),
            received: Some(0),
            total: None,
            rules: Rules::default(),
            end: None,
        };
        if let Some(count) = count {
            meter.rules.begin(count.key);
        }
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
        let Some(listener) = session.listener() else {
            return;
        };
        let counting = &self.data_sessions.counting;
        let counted = counting.of_context.get(&context).copied();
        let waiting = counted.and_then(|seid| counting.meters.get(&seid));
        let waiting = waiting.map_or(0, Meter::waiting);
        let (wanted, plane) = (session.count(waiting), session.user_plane);
        let Some(seid) = counted.or(plane.filter(|_| wanted.is_some())) else {
            return;
        };
        if counted.is_none() {
            self.start_counting((context, seid), listener, None);
        }
        let meter = self.data_sessions.counting.meters.get(&seid);
        let Some(before) = meter.map(|meter| meter.count) else {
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
                    if let Some(wanted) = wanted
                        && before != Some(wanted.key)
                    {
                        meter.rules.begin(wanted.key);
                        if counted.is_some() {
                            meter.received = None;
                        }
                    }
                    meter.count = wanted;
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
        reports: impl Iterator<Item = (UrrId, u32, Option<VolumeMeasurement>)>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(meter) = self.data_sessions.counting.meters.get_mut(&seid) else {
            return;
        };
        let (supi, session) = meter.listener.session();
        for (UrrId(key), number, volume) in reports {
            if !meter.rules.is_new(key, number) {
                continue;
            }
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

    /// Tells the PCF or the CHF what was used, unless it has not answered the last report yet, or hears
    /// of it with the end.
    pub(super) fn report_usage(&mut self, seid: Seid, ctx: &mut Ctx<'_, Self>) {
        let Some(meter) = self.data_sessions.counting.meters.get_mut(&seid) else {
            return;
        };
        if meter.end.is_some() || meter.report.is_some() {
            return;
        }
        let session = self.data_sessions.contexts.get_mut(&meter.context);
        let is_asked = session.is_some_and(DataSession::has_to_ask);
        if meter.waiting.is_empty() && !is_asked {
            return;
        }
        let used = core::mem::take(&mut meter.waiting);
        let id = match meter.listener {
            Listener::Pcf(policy) => {
                let Some(pcf) = self.config.pcf else {
                    return;
                };
                let operation = UpdateSmPolicy { policy, used };
                let request = |id| npcf::Message::UpdateSmPolicy(Request { id, operation }).into();
                self.tell_until_answered(pcf, request, ctx)
            }
            Listener::Chf(charging, _) => {
                let Some(id) = self.ask_for_more(charging, &used, ctx) else {
                    return;
                };
                id
            }
        };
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
            let known = meter.count.map(|count| count.key);
            if !meter.is_outdated || key(monitoring) > known {
                self.count_until(meter.context, monitoring, ctx);
            }
        }
        self.report_is_over(response.id, ctx);
    }

    /// The session in the UPF that a report is about, if it still waits for an answer.
    pub(super) fn reported(&self, id: RequestId) -> Option<(Seid, SmContextRef)> {
        let counting = &self.data_sessions.counting;
        let seid = *counting.reports.get(&id)?;
        Some((seid, counting.meters.get(&seid)?.context))
    }

    /// The session in the UPF that counts for a data session.
    pub(super) fn counts_at(&self, context: SmContextRef) -> Option<Seid> {
        let counting = &self.data_sessions.counting;
        counting.of_context.get(&context).copied()
    }

    /// Whether the CHF will hear of the end of this from here.
    pub(super) fn counts_for(&self, charging: ChargingRef) -> bool {
        let mut meters = self.data_sessions.counting.meters.values();
        meters.any(|meter| matches!(meter.listener, Listener::Chf(it, _) if it == charging))
    }

    /// Has the UPF say what was used until now.
    pub(super) fn count_now(&mut self, seid: Seid, ctx: &mut Ctx<'_, Self>) {
        let meter = self.data_sessions.counting.meters.get(&seid);
        let Some(count) = meter.and_then(|meter| meter.count) else {
            return;
        };
        // Otherwise the session ends with the association.
        if let Err(NotSent::Invalid(error)) =
            self.change_plane(seid, PlaneChange::Ask(count.key), ctx)
        {
            ctx.emit(|| Event::NotSent(error));
        }
    }

    /// The PCF or the CHF has a report, or does not answer. The next one can follow.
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

    /// The data session is over. Returns who hears of it from here, which may be later, when the UPF has
    /// said how much was used in the end.
    pub(super) fn stop_counting(
        &mut self,
        context: SmContextRef,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<Listener> {
        let counting = &mut self.data_sessions.counting;
        let seid = counting.of_context.remove(&context)?;
        let meter = counting.meters.get_mut(&seid)?;
        meter.end.get_or_insert_default().is_over = true;
        let listener = meter.listener;
        self.tell_the_end(seid, ctx);
        Some(listener)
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

    /// Tells the PCF or the CHF, once everybody is done and it has the reports of before.
    fn tell_the_end(&mut self, seid: Seid, ctx: &mut Ctx<'_, Self>) {
        let meter = self.data_sessions.counting.meters.get(&seid);
        let is_done = meter.is_some_and(|meter| {
            let is_over = meter.end.is_some_and(|end| end.is_counted && end.is_over);
            is_over && meter.report.is_none()
        });
        if is_done && let Some(meter) = self.forget_meter(seid) {
            match meter.listener {
                Listener::Pcf(policy) => self.delete_policy(policy, meter.waiting, ctx),
                Listener::Chf(charging, _) => self.stop_charging(charging, &meter.waiting, ctx),
            }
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
    /// that somebody should hear of.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers() -> Numbers {
        Numbers {
            rule: 1,
            next: 0,
            missing: Vec::new(),
            is_ambiguous: false,
        }
    }

    #[test]
    fn each_report_counts_once_in_any_order() {
        let mut numbers = numbers();
        let come = [0, 0, 3, 1, 3, 1, 2, 4, 2, 0, 4];
        let new = come.map(|number| numbers.is_new(number));
        let expected = [
            true, false, true, true, false, false, true, true, false, false, false,
        ];
        assert_eq!(new, expected);
        assert_eq!(numbers.missing, [0_u32; 0]);
    }

    #[test]
    fn only_the_last_rules_are_known() {
        let mut rules = Rules::default();
        for rule in 0..20 {
            rules.begin(rule);
            assert!(rules.is_new(rule, 0) && !rules.is_new(rule, 0));
        }
        assert_eq!(rules.0.len(), MOST_RULES);
        assert!(!rules.is_new(17, 0));
    }

    #[test]
    fn a_upf_cannot_fill_the_memory_with_numbers() {
        let mut numbers = numbers();
        for number in (0..1000)
            .map(|it| it * 2 + 1)
            .chain([u32::MAX - 1, u32::MAX])
        {
            assert!(numbers.is_new(number));
            assert!(numbers.missing.len() <= MOST_BEHIND as usize);
        }
        assert!(numbers.is_new(u32::MAX - 2));
        assert!(!numbers.is_new(1998));
    }
}
