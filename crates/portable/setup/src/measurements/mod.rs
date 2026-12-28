//! Performance measurements with the names and rules of TS 28.552, for each interval of a run.
//!
//! They come from the events of the run alone. `docs/datasets.md` lists them, and where they
//! deviate.

mod count;
mod handovers;
mod n9;

use std::{collections::BTreeMap, mem, time::Duration};

use rusty_core_amf as amf;
use rusty_core_codec::{
    gtpu,
    nas::RegistrationKind,
    ngap::AmfUeNgapId,
    sbi::{
        RequestId,
        nsmf::{self, CreateSmContext, SmContextRef},
    },
    traffic::{Amount, TunnelDatagram},
};
use rusty_core_gnb::{HandoverCause, ReleaseReason};
use rusty_core_node::{EventId, EventKind, FaultEffect, Input, NodeId, RunEvent, Time};
use rusty_core_sim::{Report, pairs};
use rusty_core_smf as smf;
use rusty_core_types::{PduSessionId, Snssai, Supi};
use serde::{Deserialize, Serialize};

use crate::{
    Event, Message, Timer,
    core::{AMF, SMF},
};
use count::{Counter, Gauge, Now, Times};
use handovers::Handovers;
use n9::Paths;

/// The value of one measurement for one interval. The time of the event is the end of the interval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Measured {
    /// What was measured.
    pub what: Measurement,
    /// Which part of it this is, if it is split.
    pub part: Part,
    /// How many, or how many milliseconds or microseconds.
    pub value: u64,
    /// The length of the interval in nanoseconds.
    pub interval_ns: u64,
}

/// What TS 28.552 calls a subcounter.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Part {
    /// It is not split.
    Whole,
    /// Only what is in this slice.
    Slice(Snssai),
    /// Only what failed for this reason.
    Cause(nsmf::Error),
    /// Only handovers that were not prepared for this reason, if anybody said one.
    NotPrepared(Option<HandoverCause>),
    /// Only handovers of phones whose connection to the old gNB ended for this reason, before the
    /// phone was told to go or before it arrived.
    Ended(ReleaseReason),
}

/// What is measured. The clauses are those of TS 28.552.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Measurement {
    /// The mean number of registered phones (TS 28.552 §5.2.1.1).
    RegisteredMean,
    /// The largest number of registered phones (TS 28.552 §5.2.1.2).
    RegisteredMax,
    /// Requests for an initial registration (TS 28.552 §5.2.2.1).
    RegistrationRequests,
    /// Initial registrations that the AMF accepted (TS 28.552 §5.2.2.2).
    Registrations,
    /// How long those took, as the mean (TS 28.552 §5.2.2.9).
    RegistrationTimeMean,
    /// How long the slowest of them took (TS 28.552 §5.2.2.10).
    RegistrationTimeMax,
    /// The mean number of open data sessions (TS 28.552 §5.3.1.1).
    SessionsMean,
    /// The largest number of open data sessions (TS 28.552 §5.3.1.2).
    SessionsMax,
    /// Requests to create a data session (TS 28.552 §5.3.1.3).
    SessionRequests,
    /// Data sessions that the SMF agreed to create (TS 28.552 §5.3.1.4).
    SessionCreations,
    /// Data sessions that the SMF refused to create (TS 28.552 §5.3.1.5).
    SessionFailures,
    /// How long it took to set up a data session, as the mean (TS 28.552 §5.3.1.11).
    SessionTimeMean,
    /// How long the slowest one took (TS 28.552 §5.3.1.12).
    SessionTimeMax,
    /// User packets that the UPF got on N3 (TS 28.552 §5.4.1.1).
    PacketsIn,
    /// User packets that the UPF sent on N3 (TS 28.552 §5.4.1.2).
    PacketsOut,
    /// Octets of the packets that it got (TS 28.552 §5.4.1.3).
    OctetsIn,
    /// Octets of the packets that it sent (TS 28.552 §5.4.1.4).
    OctetsOut,
    /// User packets that the UPF at the data network got on N9 (TS 28.552 §5.4.4.2.1).
    N9PacketsIn,
    /// User packets that it sent on N9 (TS 28.552 §5.4.4.2.2).
    N9PacketsOut,
    /// Octets of the packets that it got (TS 28.552 §5.4.4.2.3).
    N9OctetsIn,
    /// Octets of the packets that it sent (TS 28.552 §5.4.4.2.4).
    N9OctetsOut,
    /// How many microseconds it takes from there to the next UPF and back, as the mean
    /// (TS 28.552 §5.4.4.1.1).
    AnchorDelayMean,
    /// The same from a UPF nearer to the phones to the next one on the way to the data network
    /// (TS 28.552 §5.4.4.1.3).
    IntermediateDelayMean,
    /// Handovers that a gNB asked another one for (TS 28.552 §5.1.1.6.1.1).
    PreparationRequests,
    /// Those that the other gNB agreed to (TS 28.552 §5.1.1.6.1.2).
    Preparations,
    /// Those that did not get that far (TS 28.552 §5.1.1.6.1.3).
    PreparationFailures,
    /// Handovers that another gNB asked a gNB for (TS 28.552 §5.1.1.6.1.4).
    AllocationRequests,
    /// Those that it agreed to (TS 28.552 §5.1.1.6.1.5).
    Allocations,
    /// Those that it refused (TS 28.552 §5.1.1.6.1.6).
    AllocationFailures,
    /// Phones that a gNB told to go to another one (TS 28.552 §5.1.1.6.1.7).
    ExecutionRequests,
    /// Those that arrived there, as far as the old gNB heard (TS 28.552 §5.1.1.6.1.8).
    Executions,
    /// Those that the old gNB let go for another reason (TS 28.552 §5.1.1.6.1.9).
    ExecutionFailures,
    /// How long it took until the old gNB heard of the arrival, as the mean
    /// (TS 28.552 §5.1.1.6.1.10).
    ExecutionTimeMean,
    /// How long the slowest one took (TS 28.552 §5.1.1.6.1.11).
    ExecutionTimeMax,
}

impl Measurement {
    /// The name in TS 28.552, without the part for a slice or cause.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::RegisteredMean => "RM.RegisteredSubNbrMean",
            Self::RegisteredMax => "RM.RegisteredSubNbrMax",
            Self::RegistrationRequests => "RM.RegInitReq",
            Self::Registrations => "RM.RegInitSucc",
            Self::RegistrationTimeMean => "RM.RegTimeMean.InitialReg",
            Self::RegistrationTimeMax => "RM.RegTimeMax.InitialReg",
            Self::SessionsMean => "SM.SessionNbrMean",
            Self::SessionsMax => "SM.SessionNbrMax",
            Self::SessionRequests => "SM.PduSessionCreationReq",
            Self::SessionCreations => "SM.PduSessionCreationSucc",
            Self::SessionFailures => "SM.PduSessionCreationFail",
            Self::SessionTimeMean => "SM.PduSessionTimeMean",
            Self::SessionTimeMax => "SM.PduSessionTimeMax",
            Self::PacketsIn => "GTP.InDataPktN3UPF",
            Self::PacketsOut => "GTP.OutDataPktN3UPF",
            Self::OctetsIn => "GTP.InDataOctN3UPF",
            Self::OctetsOut => "GTP.OutDataOctN3UPF",
            Self::N9PacketsIn => "GTP.InDataPktN9PsaUpf",
            Self::N9PacketsOut => "GTP.OutDataPktN9PsaUpf",
            Self::N9OctetsIn => "GTP.InDataOctN9PsaUpf",
            Self::N9OctetsOut => "GTP.OutDataOctN9PsaUpf",
            Self::AnchorDelayMean => "GTP.RttDelayN9PsaUpfMean",
            Self::IntermediateDelayMean => "GTP.RttDelayN9IUpfMean",
            Self::PreparationRequests => "MM.HoPrepInterReq",
            Self::Preparations => "MM.HoPrepInterSucc",
            Self::PreparationFailures => "MM.HoPrepInterFail",
            Self::AllocationRequests => "MM.HoResAlloInterReq",
            Self::Allocations => "MM.HoResAlloInterSucc",
            Self::AllocationFailures => "MM.HoResAlloInterFail",
            Self::ExecutionRequests => "MM.HoExeInterReq",
            Self::Executions => "MM.HoExeInterSucc",
            Self::ExecutionFailures => "MM.HoExeInterFail",
            Self::ExecutionTimeMean => "MM.HoExeInterReq.TimeMean",
            Self::ExecutionTimeMax => "MM.HoExeInterReq.TimeMax",
        }
    }

    /// Whether it counts what happens. If not, the values of intervals cannot be added up.
    #[must_use]
    pub const fn is_counter(self) -> bool {
        match self {
            Self::RegistrationRequests
            | Self::Registrations
            | Self::SessionRequests
            | Self::SessionCreations
            | Self::SessionFailures
            | Self::PacketsIn
            | Self::PacketsOut
            | Self::OctetsIn
            | Self::OctetsOut
            | Self::N9PacketsIn
            | Self::N9PacketsOut
            | Self::N9OctetsIn
            | Self::N9OctetsOut
            | Self::PreparationRequests
            | Self::Preparations
            | Self::PreparationFailures
            | Self::AllocationRequests
            | Self::Allocations
            | Self::AllocationFailures
            | Self::ExecutionRequests
            | Self::Executions
            | Self::ExecutionFailures => true,
            Self::RegisteredMean
            | Self::RegisteredMax
            | Self::RegistrationTimeMean
            | Self::RegistrationTimeMax
            | Self::SessionsMean
            | Self::SessionsMax
            | Self::SessionTimeMean
            | Self::SessionTimeMax
            | Self::AnchorDelayMean
            | Self::IntermediateDelayMean
            | Self::ExecutionTimeMean
            | Self::ExecutionTimeMax => false,
        }
    }
}

/// Follows a run and measures it. It is saved with the run.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Measurements {
    clock: Clock,
    amf: Registrations,
    smf: Sessions,
    /// For each UPF.
    upfs: BTreeMap<NodeId, Traffic>,
    /// For each UPF that is connected to others.
    paths: BTreeMap<NodeId, Paths>,
    gnbs: Handovers,
}

/// The interval that is measured now, in nanoseconds.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Clock {
    /// Nothing is measured if this is 0.
    every: u64,
    start: u64,
    /// The planned end of the run. An interval ends there too. 0 if there is none.
    stop: u64,
}

impl Clock {
    fn end(&self) -> Option<u64> {
        let end = self.start.checked_add(self.every)?;
        let end = if self.start < self.stop {
            end.min(self.stop)
        } else {
            end
        };
        (end > self.start).then_some(end)
    }
}

impl Measurements {
    /// Measures each interval of `every`. The last one ends at `stop`, if that is planned.
    /// `connected` are the UPFs with a connection to others, and whether each reaches a server.
    pub(crate) fn new(
        slices: &[Snssai],
        upfs: impl Iterator<Item = NodeId>,
        connected: impl Iterator<Item = (NodeId, bool)>,
        every: Duration,
        stop: Option<Duration>,
    ) -> Self {
        let nanos = |duration: Duration| u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        // Slices that nobody asks for and UPFs that nobody uses have values too, all of them 0.
        Self {
            clock: Clock {
                every: nanos(every),
                start: 0,
                stop: stop.map_or(0, nanos),
            },
            smf: Sessions {
                slices: (slices.iter().map(|slice| (*slice, OfSlice::default()))).collect(),
                ..Sessions::default()
            },
            upfs: upfs.map(|upf| (upf, Traffic::default())).collect(),
            paths: connected
                .map(|(upf, can_be_anchor)| (upf, Paths::new(can_be_anchor)))
                .collect(),
            ..Self::default()
        }
    }

    /// When the interval is over. What happens at that moment still belongs to it.
    pub(crate) fn next_report(&self) -> Option<Time> {
        self.clock.end().map(Time::from_nanos)
    }

    /// Ends the interval and says what was measured.
    pub(crate) fn report(&mut self) -> Vec<Report<Event>> {
        let Some(end) = self.clock.end() else {
            return Vec::new();
        };
        let start = mem::replace(&mut self.clock.start, end);
        let mut reports = Vec::new();
        let mut add = |node: NodeId, what: Measurement, part: Part, (value, cause)| {
            reports.push(Report {
                node,
                cause,
                event: Event::Measured(Measured {
                    what,
                    part,
                    value,
                    interval_ns: end - start,
                }),
            });
        };
        self.amf.close(start, end, &mut |what, part, value| {
            add(AMF, what, part, value);
        });
        self.smf.close(start, end, &mut |what, part, value| {
            add(SMF, what, part, value);
        });
        for (upf, traffic) in &mut self.upfs {
            traffic.close(&mut |what, part, value| add(*upf, what, part, value));
        }
        for (upf, paths) in &mut self.paths {
            paths.close(&mut |what, part, value| add(*upf, what, part, value));
        }
        self.gnbs.close(&mut add);
        reports
    }

    /// Takes note of an event.
    pub(crate) fn add(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let now = Now {
            time: event.time.as_nanos(),
            event: event.id,
        };
        if let Some(paths) = self.paths.get_mut(&event.node) {
            match &event.kind {
                EventKind::Input(input) => {
                    let message = match input {
                        Input::Message { message, .. } => Some(message.without_keys()),
                        _ => None,
                    };
                    paths.handles(message, now);
                }
                EventKind::Sent { message, .. } => paths.sent(&message.without_keys(), now),
                EventKind::Reported(Event::Upf(report)) => paths.reported(report, now),
                _ => {}
            }
        }
        match (&event.kind, event.node) {
            (EventKind::Reported(Event::Amf(report)), _) => self.amf.reported(report, now),
            (EventKind::Reported(Event::Smf(report)), _) => self.smf.reported(report, now),
            (EventKind::Reported(Event::Gnb(report)), gnb) => self.gnbs.reported(gnb, report, now),
            (EventKind::Sent { to: SMF, message }, AMF) => {
                if let Message::Nsmf(nsmf::Message::CreateSmContext(request)) =
                    message.without_keys()
                {
                    self.smf.asked(request.id, &request.operation, now);
                }
            }
            (EventKind::Sent { to: AMF, message }, SMF) => {
                if let Message::Nsmf(nsmf::Message::CreateSmContextResponse(answer)) =
                    message.without_keys()
                {
                    let created = answer.result.map(|created| created.context);
                    let result = created.map_err(|refusal| refusal.error);
                    self.smf.answered(answer.id, result, now);
                }
            }
            (EventKind::Sent { message, .. }, node) if let Some(upf) = self.upfs.get_mut(&node) => {
                if let Message::N3(datagram) = message.without_keys() {
                    upf.sent.add(&datagram, now);
                }
            }
            (EventKind::Input(Input::Message { message, .. }), SMF) => {
                if let Message::Nsmf(message) = message.without_keys() {
                    self.smf.received(&message, now);
                }
            }
            (EventKind::Input(Input::Message { message, .. }), node)
                if let Some(upf) = self.upfs.get_mut(&node) =>
            {
                if let Message::N3(datagram) = message.without_keys() {
                    upf.received.add(&datagram, now);
                }
            }
            // What the node counted goes on in the measurements, but what it had is gone.
            (
                EventKind::Fault {
                    effect: FaultEffect::Restarted,
                    ..
                },
                node,
            ) => match node {
                AMF => self.amf.restarted(now),
                SMF => self.smf.restarted(now),
                // Whatever else it is, a node that is no gNB has no handovers to forget.
                node => self.gnbs.restarted(node),
            },
            _ => {}
        }
    }
}

/// Takes the value of a measurement, and what caused it.
type Add<'a> = &'a mut dyn FnMut(Measurement, Part, (u64, Option<EventId>));

/// What the AMF does.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Registrations {
    registered: Gauge,
    requests: Counter,
    successes: Counter,
    times: Times,
    /// When the AMF got the requests for an initial registration that it has not accepted yet.
    #[serde(with = "pairs")]
    waiting: BTreeMap<AmfUeNgapId, u64>,
}

impl Registrations {
    fn reported(&mut self, report: &amf::Event, now: Now) {
        match report {
            amf::Event::RegistrationRequested {
                phone,
                kind,
                is_repeated,
            } => {
                if *kind == RegistrationKind::Initial {
                    self.requests.add(1, now);
                    let first = self.waiting.entry(*phone).or_insert(now.time);
                    if !is_repeated {
                        *first = now.time;
                    }
                }
            }
            amf::Event::RegistrationAccepted(phone) => {
                if let Some(since) = self.waiting.remove(phone) {
                    self.successes.add(1, now);
                    self.times.add(now.time - since, now);
                }
            }
            amf::Event::NotRegistered { phone, .. } | amf::Event::PhoneReleased(phone) => {
                self.waiting.remove(phone);
            }
            amf::Event::RegisteredPhones(number) => self.registered.set(*number as u64, now),
            _ => {}
        }
    }

    fn restarted(&mut self, now: Now) {
        self.registered.set(0, now);
        self.waiting.clear();
    }

    fn close(&mut self, start: u64, end: u64, add: Add<'_>) {
        let (mean, max) = self.registered.close(start, end);
        add(Measurement::RegisteredMean, Part::Whole, mean);
        add(Measurement::RegisteredMax, Part::Whole, max);
        let requests = self.requests.close();
        add(Measurement::RegistrationRequests, Part::Whole, requests);
        let successes = self.successes.close();
        add(Measurement::Registrations, Part::Whole, successes);
        if let Some((mean, max)) = self.times.close() {
            add(Measurement::RegistrationTimeMean, Part::Whole, mean);
            add(Measurement::RegistrationTimeMax, Part::Whole, max);
        }
    }
}

/// What the SMF does.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Sessions {
    #[serde(with = "pairs")]
    slices: BTreeMap<Snssai, OfSlice>,
    #[serde(with = "pairs")]
    failures: BTreeMap<nsmf::Error, Counter>,
    /// Requests that the SMF has not answered yet.
    #[serde(with = "pairs")]
    asked: BTreeMap<RequestId, Asked>,
    /// Sessions that the SMF agreed to and that are not open yet.
    #[serde(with = "pairs")]
    opening: BTreeMap<SmContextRef, Session>,
    /// The names of the contexts in `opening`.
    #[serde(with = "pairs")]
    contexts: BTreeMap<(Supi, PduSessionId), SmContextRef>,
    /// Those that are open, and their slice.
    #[serde(with = "pairs")]
    open: BTreeMap<(Supi, PduSessionId), Snssai>,
}

/// What the SMF does for one slice.
#[derive(Clone, Default, Serialize, Deserialize)]
struct OfSlice {
    open: Gauge,
    requests: Counter,
    creations: Counter,
    times: Times,
}

/// A request to create a session.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Asked {
    session: Session,
    /// How many copies of it arrived that the SMF has not answered yet. It answers each one.
    copies: u32,
}

/// A session that is being set up.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Session {
    key: (Supi, PduSessionId),
    slice: Snssai,
    /// When the AMF asked for it.
    asked: u64,
    /// When the SMF heard from the gNB that it is ready.
    ready: Option<u64>,
}

impl Sessions {
    /// The AMF sent a request.
    fn asked(&mut self, id: RequestId, request: &CreateSmContext, now: Now) {
        let session = Session {
            key: (request.supi, request.session),
            slice: request.slice,
            asked: now.time,
            ready: None,
        };
        self.asked.insert(id, Asked { session, copies: 0 });
    }

    fn received(&mut self, message: &nsmf::Message, now: Now) {
        match message {
            nsmf::Message::CreateSmContext(request) => {
                let slice = self.slices.entry(request.operation.slice).or_default();
                slice.requests.add(1, now);
                // A copy can arrive after the answer to the first one.
                if !self.asked.contains_key(&request.id) {
                    self.asked(request.id, &request.operation, now);
                }
                if let Some(asked) = self.asked.get_mut(&request.id) {
                    asked.copies += 1;
                }
            }
            nsmf::Message::UpdateSmContext(request)
                if matches!(request.operation.gnb, Some(nsmf::FromGnb::SetUp(_))) =>
            {
                if let Some(session) = self.opening.get_mut(&request.operation.context) {
                    session.ready.get_or_insert(now.time);
                }
            }
            _ => {}
        }
    }

    /// The SMF answered a request.
    fn answered(&mut self, id: RequestId, result: Result<SmContextRef, nsmf::Error>, now: Now) {
        let Some(asked) = self.asked.get_mut(&id) else {
            return; // The SMF only answers what it was asked.
        };
        let session = asked.session;
        asked.copies = asked.copies.saturating_sub(1);
        if asked.copies == 0 {
            self.asked.remove(&id);
        }
        match result {
            Ok(context) => {
                let slice = self.slices.entry(session.slice).or_default();
                slice.creations.add(1, now);
                self.opening.insert(context, session);
                if let Some(old) = self.contexts.insert(session.key, context) {
                    self.opening.remove(&old);
                }
            }
            Err(error) => self.failures.entry(error).or_default().add(1, now),
        }
    }

    fn reported(&mut self, report: &smf::Event, now: Now) {
        match report {
            smf::Event::DataSessionOpened { supi, session, .. } => {
                let key = (*supi, *session);
                let Some(session) = self.forget(key) else {
                    return;
                };
                let slice = self.slices.entry(session.slice).or_default();
                if let Some(ready) = session.ready {
                    slice.times.add(ready.saturating_sub(session.asked), now);
                }
                if self.open.insert(key, session.slice).is_none() {
                    slice.open.set(slice.open.value() + 1, now);
                }
            }
            smf::Event::DataSessionRefused { supi, session, .. } => {
                self.forget((*supi, *session));
            }
            smf::Event::DataSessionReleased { supi, session } => {
                let key = (*supi, *session);
                self.forget(key);
                if let Some(slice) = self.open.remove(&key) {
                    let open = &mut self.slices.entry(slice).or_default().open;
                    open.set(open.value().saturating_sub(1), now);
                }
            }
            _ => {}
        }
    }

    /// A session is not being set up any more.
    fn forget(&mut self, key: (Supi, PduSessionId)) -> Option<Session> {
        self.opening.remove(&self.contexts.remove(&key)?)
    }

    fn restarted(&mut self, now: Now) {
        for slice in self.slices.values_mut() {
            slice.open.set(0, now);
        }
        self.asked.clear();
        self.opening.clear();
        self.contexts.clear();
        self.open.clear();
    }

    fn close(&mut self, start: u64, end: u64, add: Add<'_>) {
        for (slice, of) in &mut self.slices {
            let part = || Part::Slice(*slice);
            let (mean, max) = of.open.close(start, end);
            add(Measurement::SessionsMean, part(), mean);
            add(Measurement::SessionsMax, part(), max);
            add(Measurement::SessionRequests, part(), of.requests.close());
            add(Measurement::SessionCreations, part(), of.creations.close());
            if let Some((mean, max)) = of.times.close() {
                add(Measurement::SessionTimeMean, part(), mean);
                add(Measurement::SessionTimeMax, part(), max);
            }
        }
        for (cause, failures) in &mut self.failures {
            let part = Part::Cause(*cause);
            add(Measurement::SessionFailures, part, failures.close());
        }
    }
}

/// What the UPF receives from and sends to gNBs.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Traffic {
    received: Volume,
    sent: Volume,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Volume {
    packets: Counter,
    octets: Counter,
}

impl Volume {
    /// Counts a GTP-U packet if it carries one of a user.
    fn add(&mut self, datagram: &TunnelDatagram, now: Now) {
        let TunnelDatagram {
            octets, stands_for, ..
        } = datagram;
        let Ok(packet) = gtpu::Packet::decode(octets) else {
            return;
        };
        let gtpu::Message::Data(carried) = packet.message else {
            return;
        };
        // Every packet that this one stands for would have had such a header of its own.
        let header = (octets.len() - carried.len()) as u64;
        let amount = stands_for.unwrap_or(Amount {
            packets: 1,
            octets: carried.len() as u64,
        });
        let headers = amount.packets.saturating_mul(header);
        self.packets.add(amount.packets, now);
        self.octets.add(amount.octets.saturating_add(headers), now);
    }

    fn close(&mut self, [packets, octets]: [Measurement; 2], add: Add<'_>) {
        add(packets, Part::Whole, self.packets.close());
        add(octets, Part::Whole, self.octets.close());
    }
}

impl Traffic {
    fn close(&mut self, add: Add<'_>) {
        let (packets, octets) = (Measurement::PacketsIn, Measurement::OctetsIn);
        self.received.close([packets, octets], add);
        let (packets, octets) = (Measurement::PacketsOut, Measurement::OctetsOut);
        self.sent.close([packets, octets], add);
    }
}
