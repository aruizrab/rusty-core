//! Performance measurements with the names and rules of TS 28.552, for each interval of a run.
//!
//! They come from the events of the run alone. `docs/datasets.md` lists them, and where they
//! deviate.

mod count;
mod openmetrics;

use std::collections::BTreeMap;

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
use rusty_core_node::{EventKind, FaultEffect, Input, NodeId, RunEvent};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AMF, Event, Message, SMF, Timer, UPF};
use rusty_core_smf as smf;
use rusty_core_types::{PduSessionId, Snssai, Supi};

use count::{Counter, Gauge, Now, Times};
pub(crate) use openmetrics::OpenMetrics;

/// The value of one measurement for one interval.
#[derive(Clone, Debug)]
pub(crate) struct Measured {
    pub(crate) what: Measurement,
    /// Which part of it this is, if it is split.
    pub(crate) part: Part,
    pub(crate) value: u64,
    /// The last event that changed the value, or the one that reached a maximum.
    pub(crate) cause: Option<u64>,
    /// The end of the interval in nanoseconds.
    pub(crate) end: u64,
    /// The length of the interval in nanoseconds.
    pub(crate) length: u64,
}

/// What TS 28.552 calls a subcounter.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Part {
    Whole,
    Slice(Snssai),
    /// Why something failed.
    Cause(String),
}

/// What is measured. The clauses are those of TS 28.552.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Measurement {
    /// TS 28.552 §5.2.1.1.
    RegisteredMean,
    /// TS 28.552 §5.2.1.2.
    RegisteredMax,
    /// TS 28.552 §5.2.2.1.
    RegistrationRequests,
    /// TS 28.552 §5.2.2.2.
    Registrations,
    /// TS 28.552 §5.2.2.9.
    RegistrationTimeMean,
    /// TS 28.552 §5.2.2.10.
    RegistrationTimeMax,
    /// TS 28.552 §5.3.1.1.
    SessionsMean,
    /// TS 28.552 §5.3.1.2.
    SessionsMax,
    /// TS 28.552 §5.3.1.3.
    SessionRequests,
    /// TS 28.552 §5.3.1.4.
    SessionCreations,
    /// TS 28.552 §5.3.1.5.
    SessionFailures,
    /// TS 28.552 §5.3.1.11.
    SessionTimeMean,
    /// TS 28.552 §5.3.1.12.
    SessionTimeMax,
    /// TS 28.552 §5.4.1.1.
    PacketsIn,
    /// TS 28.552 §5.4.1.2.
    PacketsOut,
    /// TS 28.552 §5.4.1.3.
    OctetsIn,
    /// TS 28.552 §5.4.1.4.
    OctetsOut,
}

impl Measurement {
    /// The name in TS 28.552, without the part for a slice or cause.
    pub(crate) const fn name(self) -> &'static str {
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
        }
    }

    /// Whether it counts what happens. If not, the values of intervals cannot be added up.
    const fn is_counter(self) -> bool {
        match self {
            Self::RegistrationRequests
            | Self::Registrations
            | Self::SessionRequests
            | Self::SessionCreations
            | Self::SessionFailures
            | Self::PacketsIn
            | Self::PacketsOut
            | Self::OctetsIn
            | Self::OctetsOut => true,
            Self::RegisteredMean
            | Self::RegisteredMax
            | Self::RegistrationTimeMean
            | Self::RegistrationTimeMax
            | Self::SessionsMean
            | Self::SessionsMax
            | Self::SessionTimeMean
            | Self::SessionTimeMax => false,
        }
    }

    /// The node that is measured.
    pub(crate) const fn node(self) -> NodeId {
        match self {
            Self::RegisteredMean
            | Self::RegisteredMax
            | Self::RegistrationRequests
            | Self::Registrations
            | Self::RegistrationTimeMean
            | Self::RegistrationTimeMax => AMF,
            Self::SessionsMean
            | Self::SessionsMax
            | Self::SessionRequests
            | Self::SessionCreations
            | Self::SessionFailures
            | Self::SessionTimeMean
            | Self::SessionTimeMax => SMF,
            Self::PacketsIn | Self::PacketsOut | Self::OctetsIn | Self::OctetsOut => UPF,
        }
    }
}

/// Follows a run and measures it.
pub(crate) struct Measurements {
    clock: Clock,
    amf: Registrations,
    smf: Sessions,
    upf: Traffic,
}

/// The interval that is measured now, in nanoseconds.
struct Clock {
    every: u64,
    start: u64,
    /// The end of the run.
    stop: u64,
}

impl Clock {
    /// The last interval is shorter if the run is not a multiple of them.
    fn end(&self) -> u64 {
        self.start.saturating_add(self.every).min(self.stop)
    }
}

impl Measurements {
    pub(crate) fn new(scenario: &Scenario) -> Self {
        let nanos =
            |duration: std::time::Duration| u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        // Slices that nobody asks for have values too, all of them 0.
        let slices = scenario.network.slices.iter();
        Self {
            clock: Clock {
                every: nanos(scenario.capture.measure_every).max(1),
                start: 0,
                stop: nanos(scenario.stop.at),
            },
            amf: Registrations::default(),
            smf: Sessions {
                slices: slices.map(|slice| (*slice, OfSlice::default())).collect(),
                ..Sessions::default()
            },
            upf: Traffic::default(),
        }
    }

    /// The values of the next interval that is over when something happens at `time`. To be
    /// called until there is none, before [`add`](Self::add).
    pub(crate) fn over_at(&mut self, time: u64) -> Option<Vec<Measured>> {
        let end = self.clock.end();
        // What happens at the very end of the run belongs to the last interval.
        (time >= end && end < self.clock.stop).then(|| self.close(end))
    }

    /// The values of the next interval until the end of the run.
    pub(crate) fn rest(&mut self) -> Option<Vec<Measured>> {
        (self.clock.start < self.clock.stop).then(|| self.close(self.clock.end()))
    }

    fn close(&mut self, end: u64) -> Vec<Measured> {
        let start = std::mem::replace(&mut self.clock.start, end);
        let mut values = Vec::new();
        let mut add = |what, part: &Part, (value, cause): (u64, Option<u64>)| {
            values.push(Measured {
                what,
                part: part.clone(),
                value,
                cause,
                end,
                length: end - start,
            });
        };
        self.amf.close(start, end, &mut add);
        self.smf.close(start, end, &mut add);
        self.upf.close(&mut add);
        values
    }

    /// Takes note of an event. `sent` is what a node sent, without keys, if the event is that.
    pub(crate) fn add(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
        sent: Option<&Message>,
    ) {
        let now = Now {
            time: event.time.as_nanos(),
            event: event.id.as_u64(),
        };
        match (&event.kind, event.node) {
            (EventKind::Reported(Event::Amf(report)), _) => self.amf.reported(report, now),
            (EventKind::Reported(Event::Smf(report)), _) => self.smf.reported(report, now),
            (EventKind::Sent { .. }, AMF) => {
                if let Some(Message::Nsmf(nsmf::Message::CreateSmContext(request))) = sent {
                    self.smf.asked(request.id, &request.operation, now);
                }
            }
            (EventKind::Sent { .. }, SMF) => {
                if let Some(Message::Nsmf(nsmf::Message::CreateSmContextResponse(answer))) = sent {
                    let result = answer.result.as_ref().map_err(|refusal| refusal.error);
                    self.smf.answered(answer.id, result.copied(), now);
                }
            }
            (EventKind::Sent { .. }, UPF) => {
                if let Some(Message::N3(datagram)) = sent {
                    self.upf.packets[1].add(datagram, now);
                }
            }
            (EventKind::Input(Input::Message { message, .. }), SMF) => {
                if let Message::Nsmf(message) = message.without_keys() {
                    self.smf.received(&message, now);
                }
            }
            (EventKind::Input(Input::Message { message, .. }), UPF) => {
                if let Message::N3(datagram) = message.without_keys() {
                    self.upf.packets[0].add(&datagram, now);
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
                _ => {}
            },
            _ => {}
        }
    }
}

/// Takes the value of a measurement, and what caused it.
type Add<'a> = &'a mut dyn FnMut(Measurement, &Part, (u64, Option<u64>));

/// What the AMF does.
#[derive(Default)]
struct Registrations {
    registered: Gauge,
    requests: Counter,
    accepted: Counter,
    times: Times,
    /// When the AMF got the requests for an initial registration that it has not accepted yet.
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
                    self.accepted.add(1, now);
                    self.times.add(now.time - since, now);
                }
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
        add(Measurement::RegisteredMean, &Part::Whole, mean);
        add(Measurement::RegisteredMax, &Part::Whole, max);
        let requests = self.requests.close();
        add(Measurement::RegistrationRequests, &Part::Whole, requests);
        let accepted = self.accepted.close();
        add(Measurement::Registrations, &Part::Whole, accepted);
        if let Some((mean, max)) = self.times.close() {
            add(Measurement::RegistrationTimeMean, &Part::Whole, mean);
            add(Measurement::RegistrationTimeMax, &Part::Whole, max);
        }
    }
}

/// What the SMF does.
#[derive(Default)]
struct Sessions {
    slices: BTreeMap<Snssai, OfSlice>,
    failures: BTreeMap<String, Counter>,
    /// Requests that the SMF has not answered yet.
    asked: BTreeMap<RequestId, Session>,
    /// Sessions that the SMF agreed to and that are not open yet.
    opening: BTreeMap<SmContextRef, Session>,
    /// The names of the contexts in `opening`.
    contexts: BTreeMap<(Supi, PduSessionId), SmContextRef>,
    /// Those that are open, and their slice.
    open: BTreeMap<(Supi, PduSessionId), Snssai>,
}

/// What the SMF does for one slice.
#[derive(Default)]
struct OfSlice {
    open: Gauge,
    requests: Counter,
    creations: Counter,
    times: Times,
}

/// A session that is being set up.
#[derive(Clone, Copy)]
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
        self.asked.insert(id, session);
    }

    fn received(&mut self, message: &nsmf::Message, now: Now) {
        match message {
            nsmf::Message::CreateSmContext(request) => {
                let slice = self.slices.entry(request.operation.slice).or_default();
                slice.requests.add(1, now);
                // A second copy arrives after the answer to the first one.
                if !self.asked.contains_key(&request.id) {
                    self.asked(request.id, &request.operation, now);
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
        let asked = self.asked.remove(&id);
        match (result, asked) {
            (Ok(context), Some(session)) => {
                let slice = self.slices.entry(session.slice).or_default();
                slice.creations.add(1, now);
                self.opening.insert(context, session);
                if let Some(old) = self.contexts.insert(session.key, context) {
                    self.opening.remove(&old);
                }
            }
            (Err(error), _) => {
                let failures = self.failures.entry(format!("{error:?}")).or_default();
                failures.add(1, now);
            }
            // The SMF only answers what it was asked.
            (Ok(_), None) => {}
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
            let part = &Part::Slice(*slice);
            let (mean, max) = of.open.close(start, end);
            add(Measurement::SessionsMean, part, mean);
            add(Measurement::SessionsMax, part, max);
            add(Measurement::SessionRequests, part, of.requests.close());
            add(Measurement::SessionCreations, part, of.creations.close());
            if let Some((mean, max)) = of.times.close() {
                add(Measurement::SessionTimeMean, part, mean);
                add(Measurement::SessionTimeMax, part, max);
            }
        }
        for (cause, failures) in &mut self.failures {
            let part = &Part::Cause(cause.clone());
            add(Measurement::SessionFailures, part, failures.close());
        }
    }
}

/// What the UPF receives from and sends to gNBs.
#[derive(Default)]
struct Traffic {
    /// Received, then sent.
    packets: [Volume; 2],
}

#[derive(Default)]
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
}

impl Traffic {
    fn close(&mut self, add: Add<'_>) {
        let [received, sent] = &mut self.packets;
        for (volume, packets, octets) in [
            (received, Measurement::PacketsIn, Measurement::OctetsIn),
            (sent, Measurement::PacketsOut, Measurement::OctetsOut),
        ] {
            add(packets, &Part::Whole, volume.packets.close());
            add(octets, &Part::Whole, volume.octets.close());
        }
    }
}
