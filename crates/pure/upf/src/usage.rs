//! Measures the traffic of sessions, and reports it (TS 29.244 §5.2.2). Also notices sessions
//! without packets (TS 29.244 §5.11.2).

use alloc::{boxed::Box, collections::BTreeSet, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    pfcp::{
        CreateUrr, FailedRuleId, FinalUsageReport, MeasurementInformation, MeasurementMethod,
        ModificationFlags, PdrId, QueryUrr, RemoveUrr, ReportType, ReportingTriggers, Seid,
        SessionModificationRequest, SessionReportRequest, Timestamp, UpdateUrr, UrrId,
        UsageInformation, UsageReport, UsageReportTrigger, Volume, VolumeMeasurement,
    },
    rate::Way,
    traffic::Amount,
};
use rusty_core_node::{Ctx, Time, TimerId};
use rusty_core_types::SmallMap;
use serde::{Deserialize, Serialize};

use crate::{
    Event, Purpose, Timer, Upf,
    rules::{Refusal, Rules, ensure, failed},
};

/// What an SMF wants to know about the packets of a session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Usage {
    /// One for each usage reporting rule.
    meters: SmallMap<UrrId, Meter>,
    silence: Option<Silence>,
}

/// Until when a session may be without packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Silence {
    limit: Duration,
    /// When the last packet came, or the SMF asked.
    since: Time,
    /// Runs until the session may have been silent for too long. `None` after the report, until the
    /// next packet.
    timer: Option<TimerId>,
}

/// So much, each on its own. A limit of zero for a quota lets nothing pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Limits {
    /// In octets, both directions together.
    total: Option<u64>,
    /// In octets, from the phone.
    uplink: Option<u64>,
    /// In octets, to the phone.
    downlink: Option<u64>,
    time: Option<Duration>,
}

impl Limits {
    fn new(volume: Option<Volume>, seconds: Option<u32>) -> Self {
        let volume = volume.unwrap_or_default();
        Self {
            total: volume.total,
            uplink: volume.uplink,
            downlink: volume.downlink,
            time: seconds.map(|seconds| Duration::from_secs(seconds.into())),
        }
    }

    /// Replaces the volume, the time or both, if the SMF says something about them.
    fn replace(&mut self, volume: Option<Volume>, seconds: Option<u32>) {
        let new = Self::new(volume, seconds);
        let time = new.time.or(self.time);
        if volume.is_some() {
            *self = new;
        }
        self.time = time;
    }

    const fn has_volume(self) -> bool {
        self.total.is_some() || self.uplink.is_some() || self.downlink.is_some()
    }

    fn is_volume_reached(self, used: &Used) -> bool {
        let total = used.uplink.plus(used.downlink).octets;
        self.total.is_some_and(|limit| total >= limit)
            || self.uplink.is_some_and(|limit| used.uplink.octets >= limit)
            || (self.downlink).is_some_and(|limit| used.downlink.octets >= limit)
    }

    fn is_time_reached(self, time: Duration) -> bool {
        self.time.is_some_and(|limit| time >= limit)
    }

    /// What is left after a report about this.
    fn without(self, used: &Used, time: Duration) -> Self {
        let total = used.uplink.plus(used.downlink).octets;
        let less = |limit: Option<u64>, used| limit.map(|limit| limit.saturating_sub(used));
        Self {
            total: less(self.total, total),
            uplink: less(self.uplink, used.uplink.octets),
            downlink: less(self.downlink, used.downlink.octets),
            time: self.time.map(|limit| limit.saturating_sub(time)),
        }
    }
}

/// What was measured since the last report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Used {
    uplink: Amount,
    downlink: Amount,
    /// When the first packet passed, and the last one.
    packets: Option<(Time, Time)>,
    /// How long the time was measured, without what [`Meter::running`] adds.
    time: Duration,
}

/// A usage reporting rule, and what it measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Meter {
    id: UrrId,
    method: MeasurementMethod,
    triggers: ReportingTriggers,
    information: MeasurementInformation,
    period: Option<Duration>,
    threshold: Limits,
    quota: Limits,
    /// The number of the next report.
    sequence: u32,
    /// When this measurement started.
    since: Time,
    used: Used,
    /// Since when the time is measured, in addition to what was used before.
    running: Option<Time>,
    /// What is left until a report is due.
    threshold_left: Limits,
    quota_left: Limits,
    /// Nothing passes any more, until the SMF gives a new quota.
    is_used_up: bool,
    /// Runs until the next regular report.
    period_timer: Option<TimerId>,
    /// Runs until a limit of time is reached.
    time_timer: Option<TimerId>,
}

/// Whether the UPF can measure in this way. It has no quota holding time, and measures neither
/// before the rules for quality of service nor only at times.
fn can_measure(meter: &Meter) -> bool {
    let triggers = !meter.triggers.contains(ReportingTriggers::QUHTI);
    let not_there = [MeasurementInformation::MBQE, MeasurementInformation::INAM];
    triggers && !not_there.iter().any(|it| meter.information.contains(*it))
}

/// A period of zero would never end.
fn period(seconds: Option<u32>) -> Option<Duration> {
    let seconds = seconds.filter(|seconds| *seconds > 0)?;
    Some(Duration::from_secs(seconds.into()))
}

/// Zero octets or seconds are no use as a threshold, because the UPF would report without end.
fn threshold(volume: Option<Volume>, seconds: Option<u32>) -> (Option<Volume>, Option<u32>) {
    let some = |limit: Option<u64>| limit.filter(|limit| *limit > 0);
    let volume = volume.map(|volume| Volume {
        total: some(volume.total),
        uplink: some(volume.uplink),
        downlink: some(volume.downlink),
    });
    (volume, seconds)
}

impl Meter {
    fn new(rule: &CreateUrr, now: Time) -> Self {
        let (volume, seconds) = threshold(rule.volume_threshold, rule.time_threshold);
        let mut threshold = Limits::new(volume, seconds);
        threshold.time = threshold.time.filter(|time| !time.is_zero());
        let mut meter = Self {
            id: rule.id,
            method: rule.method,
            triggers: rule.triggers,
            information: rule.information,
            period: period(rule.period),
            threshold,
            quota: Limits::new(rule.volume_quota, rule.time_quota),
            sequence: 0,
            since: now,
            used: Used::default(),
            running: None,
            threshold_left: Limits::default(),
            quota_left: Limits::default(),
            is_used_up: false,
            period_timer: None,
            time_timer: None,
        };
        meter.start_over(now);
        meter
    }

    /// Forgets what was measured, and takes the limits as the SMF gave them.
    fn start_over(&mut self, now: Time) {
        self.since = now;
        self.used = Used::default();
        let at_once = self.information.contains(MeasurementInformation::ISTM);
        self.running = (at_once && self.measures_time()).then_some(now);
        self.threshold_left = self.threshold;
        self.quota_left = self.quota;
        self.is_used_up = false;
    }

    const fn measures_time(&self) -> bool {
        self.method.contains(MeasurementMethod::DURAT)
    }

    const fn measures_volume(&self) -> bool {
        self.method.contains(MeasurementMethod::VOLUM)
    }

    /// New limits count for what was measured since the last report, too (§5.2.2.3.1).
    fn update(&mut self, update: &UpdateUrr, now: Time) {
        let UpdateUrr {
            id: _,
            method,
            triggers,
            period: new_period,
            volume_threshold,
            volume_quota,
            time_threshold,
            time_quota,
            quota_holding_time: _,
            inactivity_detection_time: _,
            information,
        } = *update;
        self.method = method.unwrap_or(self.method);
        self.triggers = triggers.unwrap_or(self.triggers);
        if information != MeasurementInformation::default() {
            self.information = information;
            let at_once = information.contains(MeasurementInformation::ISTM);
            self.running = self.running.or(at_once.then_some(now));
        }
        if !self.measures_time() {
            self.used.time = self.time(now);
            self.running = None;
        }
        if new_period.is_some() {
            self.period = period(new_period);
        }
        let (volume, seconds) = threshold(volume_threshold, time_threshold);
        for limits in [&mut self.threshold, &mut self.threshold_left] {
            limits.replace(volume, seconds);
            limits.time = limits.time.filter(|time| !time.is_zero());
        }
        for limits in [&mut self.quota, &mut self.quota_left] {
            limits.replace(volume_quota, time_quota);
        }
    }

    /// How long the time was measured since the last report.
    fn time(&self, now: Time) -> Duration {
        let running = self.running.map(|since| now.since(since));
        self.used.time.saturating_add(running.unwrap_or_default())
    }

    /// Whether there is nothing to report. Reports have whole seconds.
    fn is_empty(&self, now: Time) -> bool {
        self.used.packets.is_none() && self.time(now).as_secs() == 0
    }

    fn count(&mut self, way: Way, amount: Amount, now: Time) {
        let sum = match way {
            Way::Uplink => &mut self.used.uplink,
            Way::Downlink => &mut self.used.downlink,
        };
        *sum = sum.plus(amount);
        let first = self.used.packets.map_or(now, |(first, _)| first);
        self.used.packets = Some((first, now));
        if self.measures_time() {
            self.running = self.running.or(Some(now));
        }
    }

    /// Finds out whether the quota is used up, and which reports are due.
    fn check(&mut self, now: Time) -> UsageReportTrigger {
        let time = self.time(now);
        let (volumes, times) = (self.measures_volume(), self.measures_time());
        let used = self.used;
        let has_reached = |limits: Limits| {
            let volume = volumes && limits.is_volume_reached(&used);
            (volume, times && limits.is_time_reached(time))
        };
        let threshold = has_reached(self.threshold_left);
        let quota = has_reached(self.quota_left);
        self.is_used_up = quota.0 || quota.1;
        if self.is_used_up {
            self.used.time = time;
            self.running = None;
        }
        if self.is_empty(now) {
            return UsageReportTrigger::default();
        }
        // Without a threshold, the end of the quota is always reported (§5.2.2.2.1).
        let wants = |trigger| self.triggers.contains(trigger);
        let wants_volume = wants(ReportingTriggers::VOLQU) || !self.threshold.has_volume();
        let wants_time = wants(ReportingTriggers::TIMQU) || self.threshold.time.is_none();
        let due = [
            (
                threshold.0 && wants(ReportingTriggers::VOLTH),
                UsageReportTrigger::VOLTH,
            ),
            (
                threshold.1 && wants(ReportingTriggers::TIMTH),
                UsageReportTrigger::TIMTH,
            ),
            (quota.0 && wants_volume, UsageReportTrigger::VOLQU),
            (quota.1 && wants_time, UsageReportTrigger::TIMQU),
        ];
        let due = due.iter().filter(|(is_due, _)| *is_due);
        due.fold(UsageReportTrigger::default(), |all, (_, it)| all | *it)
    }

    /// How many octets may pass in this direction until the quota is used up. `None` without one.
    fn volume_left(&self, way: Way) -> Option<u64> {
        if !self.measures_volume() {
            return None;
        }
        let left = self.quota_left.without(&self.used, Duration::ZERO);
        let one_way = match way {
            Way::Uplink => left.uplink,
            Way::Downlink => left.downlink,
        };
        left.total.into_iter().chain(one_way).min()
    }

    /// How long until a limit of time is reached, if nothing else happens.
    fn time_left(&self, now: Time) -> Option<Duration> {
        self.running?;
        let wants = self.triggers.contains(ReportingTriggers::TIMTH);
        let threshold = self.threshold_left.time.filter(|_| wants);
        let limits = [threshold, self.quota_left.time];
        let limit = limits.into_iter().flatten().min()?;
        Some(limit.saturating_sub(self.time(now)))
    }

    /// Makes a report for another reason than a limit. It also says which limits are reached just now,
    /// because nothing is left to report about them afterwards.
    fn report_early(
        &mut self,
        reason: UsageReportTrigger,
        now: Time,
        date: impl Fn(Time) -> Timestamp,
    ) -> UsageReport {
        let due = self.check(now);
        self.report(reason | due, now, date)
    }

    /// Makes a report, and starts the next measurement (§5.2.2.3.1).
    fn report(
        &mut self,
        trigger: UsageReportTrigger,
        now: Time,
        date: impl Fn(Time) -> Timestamp,
    ) -> UsageReport {
        // What is left of a second counts for the next report.
        let whole = self.time(now).as_secs();
        let (used, start) = (self.used, self.since);
        let total = used.uplink.plus(used.downlink);
        let volume = |of: fn(Amount) -> u64| Volume {
            total: Some(of(total)),
            uplink: Some(of(used.uplink)),
            downlink: Some(of(used.downlink)),
        };
        let counts_packets = self.information.contains(MeasurementInformation::MNOP);
        let measured = VolumeMeasurement {
            octets: volume(|amount| amount.octets),
            packets: if counts_packets {
                volume(|amount| amount.packets)
            } else {
                Volume::default()
            },
        };
        let seconds = u32::try_from(whole).unwrap_or(u32::MAX);
        let report = UsageReport {
            id: self.id,
            sequence: self.sequence,
            trigger,
            start: Some(date(start)),
            end: Some(date(now)),
            volume: self.measures_volume().then_some(measured),
            duration: self.measures_time().then_some(seconds),
            first_packet: used.packets.map(|(first, _)| date(first)),
            last_packet: used.packets.map(|(_, last)| date(last)),
            information: UsageInformation::default(),
            query: None,
        };
        self.sequence = self.sequence.wrapping_add(1);
        let whole = Duration::from_secs(whole);
        let thresholds = [UsageReportTrigger::VOLTH, UsageReportTrigger::TIMTH];
        self.threshold_left = if thresholds.iter().any(|it| trigger.contains(*it)) {
            self.threshold
        } else {
            self.threshold_left.without(&used, whole)
        };
        // Zero seconds would be over at once, again and again. This threshold was reached, but the SMF
        // did not want to hear of it.
        if self.threshold_left.time.is_some_and(|left| left.is_zero()) {
            self.threshold_left.time = self.threshold.time;
        }
        self.quota_left = self.quota_left.without(&used, whole);
        self.used = Used {
            time: self.time(now).saturating_sub(whole),
            ..Used::default()
        };
        self.running = self.running.map(|_| now);
        self.since = now;
        report
    }
}

/// What the changes of a request lead to. The timers do not run for these rules any more.
#[derive(Default)]
pub(crate) struct Measured {
    pub(crate) reports: Vec<UsageReport>,
    timers: Vec<TimerId>,
}

impl Usage {
    fn ids(&self) -> BTreeSet<UrrId> {
        self.meters.keys().copied().collect()
    }

    fn is_unused(&self) -> bool {
        self.meters.is_empty() && self.silence.is_none()
    }

    fn create(&mut self, rules: &[CreateUrr], now: Time) -> Result<(), Refusal> {
        for rule in rules {
            let failure = FailedRuleId::Urr(rule.id);
            let has_more = rule.quota_holding_time.is_some()
                || rule.inactivity_detection_time.is_some_and(|it| it > 0);
            let meter = Meter::new(rule, now);
            ensure(!has_more && can_measure(&meter), failure)?;
            ensure(self.meters.insert(rule.id, meter).is_none(), failure)?;
        }
        Ok(())
    }

    fn remove(&mut self, id: UrrId) -> Result<Meter, Refusal> {
        let meter = self.meters.remove(&id);
        meter.ok_or(failed(FailedRuleId::Urr(id)))
    }

    fn get(&mut self, id: UrrId) -> Result<&mut Meter, Refusal> {
        let meter = self.meters.get_mut(&id);
        meter.ok_or(failed(FailedRuleId::Urr(id)))
    }

    fn update(&mut self, updates: &[UpdateUrr], now: Time) -> Result<(), Refusal> {
        for update in updates {
            let failure = FailedRuleId::Urr(update.id);
            let has_more = update.quota_holding_time.is_some()
                || update.inactivity_detection_time.is_some_and(|it| it > 0);
            let meter = self.get(update.id)?;
            meter.update(update, now);
            ensure(!has_more && can_measure(meter), failure)?;
        }
        Ok(())
    }

    fn timers(&self) -> impl Iterator<Item = TimerId> {
        let meters = self.meters.values();
        let meters = meters.flat_map(|meter| [meter.period_timer, meter.time_timer]);
        let silence = self.silence.and_then(|silence| silence.timer);
        meters.chain([silence]).flatten()
    }
}

/// The usage reporting rules that detection rules name.
fn named(rules: &Rules) -> BTreeSet<UrrId> {
    let pdrs = rules.pdrs.values();
    pdrs.flat_map(|pdr| &pdr.urrs).copied().collect()
}

impl Upf {
    fn date(&self) -> impl Fn(Time) -> Timestamp + use<> {
        let epoch = self.config.epoch;
        move |time| epoch.after(time.since(Time::ZERO))
    }

    /// What a new session measures, and the numbers of the rules for that.
    pub(crate) fn new_usage(
        rules: &[CreateUrr],
        inactivity: Option<u32>,
        now: Time,
    ) -> Result<(Usage, BTreeSet<UrrId>), Refusal> {
        let mut usage = Usage::default();
        usage.create(rules, now)?;
        usage.watch(inactivity, now);
        let ids = usage.ids();
        Ok((usage, ids))
    }

    /// Changes what a session measures. Reports about what the request asks for come first, with the
    /// rules as they were (§5.2.2.3.1).
    pub(crate) fn change_usage(
        &self,
        usage: &mut Usage,
        request: &SessionModificationRequest,
        now: Time,
    ) -> Result<(Measured, BTreeSet<UrrId>), Refusal> {
        let mut measured = Measured::default();
        let mut asked: BTreeSet<UrrId> = BTreeSet::new();
        for QueryUrr { id } in &request.query_urrs {
            usage.get(*id)?;
            asked.insert(*id);
        }
        if request.flags.contains(ModificationFlags::QAURR) {
            asked = usage.ids();
        }
        for RemoveUrr { id } in &request.remove_urrs {
            let mut meter = usage.remove(*id)?;
            measured.timers.extend(meter.period_timer);
            measured.timers.extend(meter.time_timer);
            if !meter.is_empty(now) {
                let report = meter.report(UsageReportTrigger::TERMR, now, self.date());
                measured.reports.push(report);
            }
        }
        for id in asked {
            // The report of one that goes says all.
            let Some(meter) = usage.meters.get_mut(&id) else {
                continue;
            };
            if !meter.is_empty(now) {
                let mut report = meter.report_early(UsageReportTrigger::IMMER, now, self.date());
                report.query = request.query;
                measured.reports.push(report);
            }
        }
        usage.create(&request.create_urrs, now)?;
        for update in &request.update_urrs {
            if update.period.is_some() {
                let timer = usage.get(update.id)?.period_timer.take();
                measured.timers.extend(timer);
            }
        }
        usage.update(&request.update_urrs, now)?;
        if request.inactivity_timer.is_some() {
            let timer = usage.silence.and_then(|silence| silence.timer);
            measured.timers.extend(timer);
            usage.watch(request.inactivity_timer, now);
        }
        let ids = usage.ids();
        Ok((measured, ids))
    }

    /// Reports about rules that no detection rule names any more. They stay, and start again when
    /// one does (§5.2.2.3.1).
    pub(crate) fn leave_usage(
        &self,
        usage: &mut Usage,
        (before, after): (&Rules, &Rules),
        measured: &mut Measured,
        now: Time,
    ) {
        for id in named(before).difference(&named(after)) {
            let Some(meter) = usage.meters.get_mut(id) else {
                continue;
            };
            if !meter.is_empty(now) {
                let report = meter.report(UsageReportTrigger::TERMR, now, self.date());
                measured.reports.push(report);
            }
            meter.start_over(now);
        }
    }

    /// Reports everything for the last time, because the session ends (§5.2.2.3.1).
    pub(crate) fn end_usage(&mut self, id: Seid, ctx: &mut Ctx<'_, Self>) -> Vec<FinalUsageReport> {
        let date = self.date();
        let session = self.sessions.get_mut(&id);
        let Some(mut usage) = session.and_then(|session| session.usage.take()) else {
            return Vec::new();
        };
        for timer in usage.timers() {
            ctx.cancel_timer(timer);
        }
        let ids = usage.ids();
        let reports = ids.into_iter().filter_map(|urr| {
            let meter = usage.meters.get_mut(&urr)?;
            Some(meter.report(UsageReportTrigger::TERMR, ctx.now(), &date))
        });
        reports.map(|report| last_report(&report)).collect()
    }

    /// After a change of the rules: stops the timers that do not count any more, starts the others,
    /// and reports what is due now.
    pub(crate) fn usage_changed(&mut self, id: Seid, measured: Measured, ctx: &mut Ctx<'_, Self>) {
        for timer in measured.timers {
            ctx.cancel_timer(timer);
        }
        let Some(usage) = self.usage_of(id) else {
            return;
        };
        for meter in usage.meters.values_mut() {
            let is_regular = meter.triggers.contains(ReportingTriggers::PERIO);
            if let (true, Some(period), None) = (is_regular, meter.period, meter.period_timer) {
                meter.period_timer = Some(ctx.set_timer(period, Timer::Period(id, meter.id)));
            }
        }
        // One that was reported already waits for a packet, unless the SMF asks anew.
        if let Some(silence) = &mut usage.silence
            && silence.timer.is_none()
            && silence.since == ctx.now()
        {
            silence.timer = Some(ctx.set_timer(silence.limit, Timer::Silence(id)));
        }
        let ids = usage.ids();
        self.check_usage(id, ids, ctx);
        let session = self.sessions.get_mut(&id);
        if let Some(session) = session
            && session.usage.as_ref().is_some_and(|it| it.is_unused())
        {
            session.usage = None;
        }
    }

    fn usage_of(&mut self, id: Seid) -> Option<&mut Usage> {
        self.sessions.get_mut(&id)?.usage.as_deref_mut()
    }

    /// Counts forwarded packets that matched this detection rule.
    pub(crate) fn measure(
        &mut self,
        id: Seid,
        pdr: PdrId,
        (way, amount): (Way, Amount),
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.sessions.get_mut(&id) else {
            return;
        };
        let Some(pdr) = session.rules().pdrs.get(&pdr) else {
            return;
        };
        if pdr.urrs.is_empty() {
            return;
        }
        // A rule counts a packet once, even if it is named twice.
        let urrs: BTreeSet<UrrId> = pdr.urrs.iter().copied().collect();
        if let Some(usage) = &mut session.usage {
            for urr in &urrs {
                if let Some(meter) = usage.meters.get_mut(urr) {
                    meter.count(way, amount, ctx.now());
                }
            }
        }
        self.check_usage(id, urrs, ctx);
    }

    /// Reports what these rules want to have reported now, and sets their timers.
    fn check_usage(
        &mut self,
        id: Seid,
        urrs: impl IntoIterator<Item = UrrId>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (now, date) = (ctx.now(), self.date());
        let Some(usage) = self.usage_of(id) else {
            return;
        };
        let mut reports = Vec::new();
        for urr in urrs {
            let Some(meter) = usage.meters.get_mut(&urr) else {
                continue;
            };
            let due = meter.check(now);
            if !due.is_empty() {
                reports.push(meter.report(due, now, &date));
                // The rest of the quota may be zero now.
                meter.check(now);
            }
            if let Some(timer) = meter.time_timer.take() {
                ctx.cancel_timer(timer);
            }
            let left = meter.time_left(now);
            meter.time_timer = left.map(|left| ctx.set_timer(left, Timer::UsageTime(id, urr)));
        }
        if !reports.is_empty() {
            self.report_usage(id, reports, ctx);
        }
    }

    /// A limit of time is reached.
    pub(crate) fn usage_time_is_up(&mut self, id: Seid, urr: UrrId, ctx: &mut Ctx<'_, Self>) {
        let usage = self.usage_of(id);
        if let Some(meter) = usage.and_then(|usage| usage.meters.get_mut(&urr)) {
            meter.time_timer = None;
            self.check_usage(id, [urr], ctx);
        }
    }

    /// It is time for a regular report, also if nothing was measured.
    pub(crate) fn period_is_over(&mut self, id: Seid, urr: UrrId, ctx: &mut Ctx<'_, Self>) {
        let (now, date) = (ctx.now(), self.date());
        let usage = self.usage_of(id);
        let Some(meter) = usage.and_then(|usage| usage.meters.get_mut(&urr)) else {
            return;
        };
        meter.period_timer = None;
        // The SMF may not want them any more.
        let is_regular = meter.triggers.contains(ReportingTriggers::PERIO);
        let Some(period) = meter.period.filter(|_| is_regular) else {
            return;
        };
        meter.period_timer = Some(ctx.set_timer(period, Timer::Period(id, urr)));
        let report = meter.report_early(UsageReportTrigger::PERIO, now, date);
        self.report_usage(id, [report].into(), ctx);
        self.check_usage(id, [urr], ctx);
    }

    fn report_usage(&mut self, id: Seid, usage: Vec<UsageReport>, ctx: &mut Ctx<'_, Self>) {
        let request = SessionReportRequest {
            kind: ReportType::USAR,
            downlink_data: None,
            usage,
            error_indication: None,
            more_reports: None,
        };
        self.send_report(id, request, Purpose::Usage(id), ctx);
    }

    /// A packet of the session came.
    pub(crate) fn hear_session(&mut self, id: Seid, ctx: &mut Ctx<'_, Self>) {
        let Some(silence) = self.usage_of(id).and_then(|it| it.silence.as_mut()) else {
            return;
        };
        silence.since = ctx.now();
        if silence.timer.is_none() {
            silence.timer = Some(ctx.set_timer(silence.limit, Timer::Silence(id)));
        }
    }

    /// The session may have been without packets for too long.
    pub(crate) fn may_be_silent(&mut self, id: Seid, ctx: &mut Ctx<'_, Self>) {
        let Some(silence) = self.usage_of(id).and_then(|it| it.silence.as_mut()) else {
            return;
        };
        let left = (silence.limit).saturating_sub(ctx.now().since(silence.since));
        if !left.is_zero() {
            silence.timer = Some(ctx.set_timer(left, Timer::Silence(id)));
            return;
        }
        silence.timer = None;
        ctx.emit(|| Event::SessionInactive(id));
        let request = SessionReportRequest {
            kind: ReportType::UPIR,
            downlink_data: None,
            usage: Vec::new(),
            error_indication: None,
            more_reports: None,
        };
        self.send_report(id, request, Purpose::Usage(id), ctx);
    }
}

impl Usage {
    /// Watches for silence from now on. Zero stops it (TS 29.244 §8.2.83).
    fn watch(&mut self, seconds: Option<u32>, now: Time) {
        self.silence = period(seconds).map(|limit| Silence {
            limit,
            since: now,
            timer: None,
        });
    }

    /// How much of this may pass before a quota of these rules is used up. The packet that uses it up is the last one.
    pub(crate) fn allows(&self, urrs: &[UrrId], way: Way, amount: Amount) -> Amount {
        let meters = urrs.iter().filter_map(|id| self.meters.get(id));
        let left = meters.filter_map(|meter| meter.volume_left(way)).min();
        left.map_or(amount, |left| {
            amount.first(left.div_ceil(amount.each().max(1)))
        })
    }

    /// Whether these detection rules let nothing pass, because a quota is used up.
    pub(crate) fn is_used_up(&self, urrs: &[UrrId]) -> bool {
        let mut meters = urrs.iter().filter_map(|id| self.meters.get(id));
        meters.any(|meter| meter.is_used_up)
    }

    pub(crate) fn boxed(self) -> Option<Box<Self>> {
        (!self.is_unused()).then(|| Box::new(self))
    }
}

fn last_report(report: &UsageReport) -> FinalUsageReport {
    let UsageReport {
        id,
        sequence,
        trigger,
        start,
        end,
        volume,
        duration,
        first_packet,
        last_packet,
        information,
        query: _,
    } = *report;
    FinalUsageReport {
        id,
        sequence,
        trigger,
        start,
        end,
        volume,
        duration,
        first_packet,
        last_packet,
        information,
    }
}
