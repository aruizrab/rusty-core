//! Performance measurements with the names and rules of TS 28.552, for each interval of a run.
//!
//! They come from the events of the run, and what [limits] did from the limits themselves. `docs/datasets.md` lists
//! them, and where they deviate.

mod cells;
mod count;
mod handovers;
mod limits;
mod n9;

use std::{mem, time::Duration};

use rusty_core_amf as amf;
use rusty_core_codec::{
    gtpu,
    nas::RegistrationKind,
    ngap::{AmfUeNgapId, Cause},
    sbi::{
        RequestId,
        nsmf::{self, CreateSmContext, SmContextRef},
    },
    traffic::{Departure, Example, TunnelDatagram, amount_of},
};
use rusty_core_gnb::{Downlink, HandoverCause, ReleaseReason};
use rusty_core_node::{EventId, EventKind, FaultEffect, Input, NodeId, RunEvent, Time};
use rusty_core_sim::{Report, pairs};
use rusty_core_smf as smf;
use rusty_core_types::{
    Gather as _, PduSessionId, Snssai, Supi,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use crate::{
    Event, Limit, LimitEvent, Message, Timer,
    core::{AMF, SMF, UPF},
    limits::Limits,
    simulation::phone_node,
};
use cells::{Cells, LastSent, packets_in};
use count::{Counter, Gauge, Now, Times, rounded};
use handovers::Handovers;
use n9::Paths;

/// The value of one measurement for one interval. The time of the event is the end of the interval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Measured {
    /// What was measured.
    pub what: Measurement,
    /// Which part of it this is, if it is split.
    pub part: Part,
    /// How many, or in the unit of the measurement.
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
    /// Only data sessions that a gNB could not serve for this reason.
    NotSetUp(Cause),
    /// Only this limit, and on a link only what goes to this node.
    Limit(Limit, Option<NodeId>),
}

/// What is measured. The clauses are those of TS 28.552. What has none is our own.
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
    /// User packets for the UPF that were lost on N3 (TS 28.552 §5.4.1.7).
    PacketsLostToUpf,
    /// User packets from the UPF that were lost on N3 (TS 28.552 §5.4.1.8).
    PacketsLostFromUpf,
    /// How long user packets took from a UPF to phones, as the mean, in tenths of a millisecond (TS 28.552 §5.4.9.1.1).
    DelayToPhones,
    /// The same from phones to a UPF (TS 28.552 §5.4.9.2.1).
    DelayFromPhones,
    /// The mean number of phones that are connected to a gNB (TS 28.552 §5.1.1.4.1).
    ConnectionsMean,
    /// The largest number of them (TS 28.552 §5.1.1.4.2).
    ConnectionsMax,
    /// Phones that a gNB turned away (TS 28.552 §5.1.1.15.3).
    ConnectionsRejected,
    /// Data sessions that a gNB could not serve (TS 28.552 §5.1.1.5.3).
    SetupFailures,
    /// User packets for a gNB that were lost on N3 (TS 28.552 §5.1.1.34).
    PacketsLostToGnb,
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
    /// How much of what a cell can send it did, in percent (TS 28.552 §5.1.1.2.1).
    DownlinkUse,
    /// The same for what it can get (TS 28.552 §5.1.1.2.2).
    UplinkUse,
    /// How long it takes until a user packet is sent to a phone, as the mean, in tenths of a millisecond
    /// (TS 28.552 §5.1.1.1.1).
    DownlinkDelay,
    /// How much of what a link or function can do it did, in percent.
    LimitUse,
    /// How many octets wait at a limit or go through it, or messages wait in a function, as the mean.
    QueueMean,
    /// The most that did.
    QueueMax,
    /// How long a packet or message waited for others at a limit, as the mean, in microseconds.
    WaitMean,
    /// How long the one waited that waited longest.
    WaitMax,
    /// Packets or messages that found no room at a limit.
    LimitDrops,
}

impl Measurement {
    /// The name in TS 28.552, without the part for a slice or cause, or our own.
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
            Self::PacketsLostToUpf => "GTP.InDataPktPacketLossN3UPF",
            Self::PacketsLostFromUpf => "GTP.OutDataPktPacketLossN3UPF",
            Self::DelayToPhones => "GTP.DelayDlPsaUpfUeMean",
            Self::DelayFromPhones => "GTP.DelayUlPsaUpfUeMean",
            Self::ConnectionsMean => "RRC.ConnMean",
            Self::ConnectionsMax => "RRC.ConnMax",
            Self::ConnectionsRejected => "RRC.ConnEstabFailCause.NetworkReject",
            Self::SetupFailures => "SM.PDUSessionSetupFail",
            Self::PacketsLostToGnb => "GTP.InDataPktPacketLossN3gNB",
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
            Self::DownlinkUse => "RRU.PrbTotDl",
            Self::UplinkUse => "RRU.PrbTotUl",
            Self::DownlinkDelay => "DRB.AirIfDelayDl",
            Self::LimitUse => "Limit.Use",
            Self::QueueMean => "Limit.QueueMean",
            Self::QueueMax => "Limit.QueueMax",
            Self::WaitMean => "Limit.WaitMean",
            Self::WaitMax => "Limit.WaitMax",
            Self::LimitDrops => "Limit.Dropped",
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
            | Self::PacketsLostToUpf
            | Self::PacketsLostFromUpf
            | Self::ConnectionsRejected
            | Self::SetupFailures
            | Self::PacketsLostToGnb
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
            | Self::ExecutionFailures
            | Self::LimitDrops => true,
            Self::RegisteredMean
            | Self::RegisteredMax
            | Self::RegistrationTimeMean
            | Self::RegistrationTimeMax
            | Self::SessionsMean
            | Self::SessionsMax
            | Self::SessionTimeMean
            | Self::SessionTimeMax
            | Self::DelayToPhones
            | Self::DelayFromPhones
            | Self::ConnectionsMean
            | Self::ConnectionsMax
            | Self::AnchorDelayMean
            | Self::IntermediateDelayMean
            | Self::ExecutionTimeMean
            | Self::ExecutionTimeMax
            | Self::DownlinkUse
            | Self::UplinkUse
            | Self::DownlinkDelay
            | Self::LimitUse
            | Self::QueueMean
            | Self::QueueMax
            | Self::WaitMean
            | Self::WaitMax => false,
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
    cells: Cells,
    handovers: Handovers,
    last_sent: LastSent,
    /// The gNBs that are off.
    off: BTreeSet<NodeId>,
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
        (upfs, gnbs): (impl Iterator<Item = NodeId>, impl Iterator<Item = NodeId>),
        connected: impl Iterator<Item = (NodeId, bool)>,
        every: Duration,
        stop: Option<Duration>,
    ) -> Self {
        let nanos = |duration: Duration| u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        // Slices that nobody asks for, and UPFs and gNBs that nobody uses, have values too, all of them 0.
        let mut of_upfs = BTreeMap::<_, Traffic>::new();
        for upf in upfs {
            of_upfs.insert(upf, Traffic::default());
        }
        for (upf, can_be_anchor) in connected {
            if let Some(upf) = of_upfs.get_mut(&upf) {
                upf.paths = Some(Paths::new(can_be_anchor));
            }
        }
        Self {
            clock: Clock {
                every: nanos(every),
                start: 0,
                stop: stop.map_or(0, nanos),
            },
            smf: Sessions {
                slices: (slices.iter().map(|slice| (*slice, OfSlice::default()))).gather(),
                ..Sessions::default()
            },
            upfs: of_upfs,
            cells: Cells::new(gnbs),
            ..Self::default()
        }
    }

    /// When the interval is over. What happens at that moment still belongs to it.
    pub(crate) fn next_report(&self) -> Option<Time> {
        self.clock.end().map(Time::from_nanos)
    }

    /// Ends the interval and says what was measured.
    pub(crate) fn report(&mut self, limits: &mut Limits) -> Vec<Report<Event>> {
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
        self.cells.close(start, end, &mut add);
        self.handovers.close(&mut add);
        for (at, usage) in limits.measure(Time::from_nanos(end)) {
            limits::close(at, &usage, end - start, &mut |what, part, value| {
                add(at.node, what, part, value);
            });
        }
        reports
    }

    /// Takes note of an event.
    pub(crate) fn add(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let now = Now {
            time: event.time.as_nanos(),
            event: event.id,
        };
        if let EventKind::Sent { to, message } = &event.kind {
            let datagram = match message.with_keys() {
                Message::N3(datagram) => Some(datagram),
                _ => None,
            };
            self.last_sent.sent(event.id, *to, datagram);
        }
        let counts = match &event.kind {
            EventKind::Input(Input::Message { .. })
            | EventKind::Reported(Event::Limit(LimitEvent::Dropped { .. })) => {
                self.last_sent.counts(event.cause)
            }
            _ => true,
        };
        if event.node.group() == UPF.group()
            && let Some(upf) = self.upfs.get_mut(&event.node)
            && let Some((datagram, then)) = upf.add(&event.kind, now)
            && let Some(departure) = &datagram.departure
            && let Some(session) = departure.session
        {
            let slice = self.smf.slice(departure.from, session);
            let volume = &mut upf.received;
            volume.arrived(departure, datagram.stands_for, slice, then);
        }
        match (&event.kind, event.node) {
            (EventKind::Reported(Event::Amf(report)), _) => self.amf.reported(report, now),
            (EventKind::Reported(Event::Smf(report)), _) => self.smf.reported(report, now),
            (EventKind::Reported(Event::Gnb(report)), gnb) => {
                self.cells.reported(gnb, report, now);
                self.handovers.reported(gnb, report, now);
            }
            (
                EventKind::Reported(Event::Limit(LimitEvent::Dropped {
                    limit: Limit::N3,
                    peer,
                    amount,
                    ..
                })),
                from,
            ) if counts => {
                self.lost(from, *peer, amount.packets, now);
            }
            (EventKind::Sent { to: SMF, message }, AMF) => {
                if let Message::Nsmf(message) = message.without_keys()
                    && let nsmf::Message::CreateSmContext(request) = *message
                {
                    self.smf.asked(request.id, &request.operation, now);
                }
            }
            (EventKind::Sent { to: AMF, message }, SMF) => {
                if let Message::Nsmf(message) = message.without_keys()
                    && let nsmf::Message::CreateSmContextResponse(answer) = *message
                {
                    let created = answer.result.map(|created| created.context);
                    let result = created.map_err(|refusal| refusal.error);
                    self.smf.answered(answer.id, result, now);
                }
            }
            (EventKind::Input(Input::Message { message, .. }), SMF) => {
                if let Message::Nsmf(message) = message.without_keys() {
                    self.smf.received(&message, now);
                }
            }
            (EventKind::Input(Input::Message { message, .. }), phone) => {
                if let Message::Downlink(Downlink::Data {
                    session, packet, ..
                }) = message.with_keys()
                    && let Some(departure) = &packet.departure
                    && let Some(upf) = self.upfs.get_mut(&departure.from)
                {
                    let slice = self.smf.slice(phone, *session);
                    upf.sent.arrived(departure, packet.stands_for, slice, now);
                }
            }
            (EventKind::Fault { effect, .. }, node) => self.struck(node, effect, now),
            _ => {}
        }
    }

    /// Takes note of what a fault did at this node, or to what it sent.
    fn struck(&mut self, node: NodeId, effect: &FaultEffect<'_, Message>, now: Now) {
        match effect {
            FaultEffect::Failed => _ = self.off.insert(node),
            FaultEffect::Started => _ = self.off.remove(&node),
            _ => {}
        }
        match effect {
            // What the node counted goes on in the measurements, but what it had is gone.
            FaultEffect::Restarted | FaultEffect::Failed => match node {
                AMF => self.amf.restarted(now),
                SMF => self.smf.restarted(now),
                // Whatever else it is, a node that is no gNB has nothing to forget.
                node => {
                    self.cells.restarted(node, now);
                    self.handovers.restarted(node);
                }
            },
            FaultEffect::Dropped => self.last_is_lost(node, now),
            FaultEffect::Changed(message) => {
                // Whoever gets it cannot tell whose packet it is.
                if matches!(message.with_keys(), Message::N3(datagram) if packets_in(datagram) == 0)
                {
                    self.last_is_lost(node, now);
                }
                self.last_sent.goes_on(now.event);
            }
            FaultEffect::Delayed { .. } => self.last_sent.goes_on(now.event),
            FaultEffect::Duplicated { .. } => self.last_sent.is_copied(now.event),
            // On N3, nothing is lost with a connection. What waited in a UPF that starts again had arrived there. But
            // nothing arrives at a gNB that is off.
            FaultEffect::LostUnderWay {
                request,
                to,
                message,
            } => {
                let counts = self.last_sent.counts(Some(*request));
                if counts
                    && self.off.contains(to)
                    && let Message::N3(datagram) = message.with_keys()
                {
                    self.lost(node, *to, packets_in(datagram), now);
                }
            }
            FaultEffect::Disconnected { .. }
            | FaultEffect::Started
            | FaultEffect::Weakened { .. } => {}
        }
    }

    /// The last message that was sent does not arrive, or is of no use there.
    fn last_is_lost(&mut self, from: NodeId, now: Now) {
        if let Some((to, packets)) = self.last_sent.take() {
            self.lost(from, to, packets, now);
        }
    }

    /// User packets did not arrive on N3.
    fn lost(&mut self, from: NodeId, to: NodeId, packets: u64, now: Now) {
        if packets == 0 {
            return;
        }
        if let Some(upf) = self.upfs.get_mut(&from) {
            upf.sent.lost.add(packets, now);
        }
        if let Some(upf) = self.upfs.get_mut(&to) {
            upf.received.lost.add(packets, now);
        } else {
            self.cells.lost(to, packets, now);
        }
    }
}

/// Takes the value of a measurement, and what caused it.
type Add<'a> = &'a mut dyn FnMut(Measurement, Part, (u64, Option<EventId>));

/// The same for a measurement of this node.
type AddOf<'a> = &'a mut dyn FnMut(NodeId, Measurement, Part, (u64, Option<EventId>));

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
    asked: BTreeMap<RequestId, Session>,
    /// Sessions that the SMF agreed to and that are not open yet.
    #[serde(with = "pairs")]
    opening: BTreeMap<SmContextRef, Session>,
    /// The names of the contexts in `opening`.
    #[serde(with = "pairs")]
    contexts: BTreeMap<(Supi, PduSessionId), SmContextRef>,
    /// The slice of each session that the SMF ever agreed to, and whether it is open. Phones send before the SMF hears
    /// that it is, and the UPF goes on for a moment after the SMF closed it or restarted.
    #[serde(with = "pairs")]
    known: BTreeMap<(NodeId, PduSessionId), (Snssai, bool)>,
}

/// What the SMF does for one slice.
#[derive(Clone, Default, Serialize, Deserialize)]
struct OfSlice {
    open: Gauge,
    requests: Counter,
    creations: Counter,
    times: Times,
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
    /// The slice of a session, also if it is not open yet or not any more.
    fn slice(&self, phone: NodeId, session: PduSessionId) -> Option<Snssai> {
        self.known.get(&(phone, session)).map(|(slice, _)| *slice)
    }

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
        let Some(session) = self.asked.remove(&id) else {
            return; // The SMF only answers what it was asked, and only once.
        };
        match result {
            Ok(context) => {
                let slice = self.slices.entry(session.slice).or_default();
                slice.creations.add(1, now);
                let key = (phone_node(session.key.0), session.key.1);
                let known = self.known.entry(key).or_insert((session.slice, false));
                if !known.1 {
                    known.0 = session.slice;
                }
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
                let key = (phone_node(key.0), key.1);
                let before = self.known.insert(key, (session.slice, true));
                if before.is_none_or(|(_, was_open)| !was_open) {
                    slice.open.set(slice.open.value() + 1, now);
                }
            }
            smf::Event::DataSessionRefused { supi, session, .. } => {
                self.forget((*supi, *session));
            }
            smf::Event::DataSessionReleased { supi, session } => {
                let key = (*supi, *session);
                self.forget(key);
                let known = self.known.get_mut(&(phone_node(key.0), key.1));
                if let Some((slice, is_open)) = known
                    && core::mem::take(is_open)
                {
                    let open = &mut self.slices.entry(*slice).or_default().open;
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
        for (_, is_open) in self.known.values_mut() {
            *is_open = false;
        }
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

const TENTH_OF_MILLISECOND: u128 = 100_000;

/// What the UPF receives from and sends to gNBs.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Traffic {
    received: Volume,
    sent: Volume,
    /// If it is connected to other UPFs.
    paths: Option<Paths>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Volume {
    packets: Counter,
    octets: Counter,
    /// How many packets were lost on the way. Those that the UPF sent are in `packets` too.
    lost: Counter,
    /// How long they took between the UPF and phones, by slice.
    #[serde(with = "pairs")]
    delays: BTreeMap<Snssai, Delays>,
}

/// How long packets took all together, in nanoseconds, and how many there were.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Delays {
    sum: u128,
    packets: u64,
    last: Option<EventId>,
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
        let amount = amount_of(*stands_for, carried.len());
        let headers = amount.packets.saturating_mul(header);
        self.packets.add(amount.packets, now);
        self.octets.add(amount.octets.saturating_add(headers), now);
    }

    fn close(&mut self, [packets, octets]: [Measurement; 2], add: Add<'_>) {
        add(packets, Part::Whole, self.packets.close());
        add(octets, Part::Whole, self.octets.close());
    }

    /// Something came to its end that began its way like this. A session that nobody knows any more has no slice.
    fn arrived(
        &mut self,
        departure: &Departure,
        stands_for: Option<Example>,
        slice: Option<Snssai>,
        now: Now,
    ) {
        let Some(slice) = slice else { return };
        let (packets, mean) = departure.on_the_way(Time::from_nanos(now.time), stands_for);
        let delays = self.delays.entry(slice).or_default();
        delays.sum += mean.as_nanos() * u128::from(packets);
        delays.packets = delays.packets.saturating_add(packets);
        delays.last = Some(now.event);
    }
}

impl Traffic {
    /// Returns a packet of a phone that has come to the UPF at the data network, and when it came.
    fn add(
        &mut self,
        event: &EventKind<'_, Message, Timer, Event>,
        now: Now,
    ) -> Option<(TunnelDatagram, Now)> {
        let message = match event {
            EventKind::Input(Input::Message { message, .. }) | EventKind::Sent { message, .. } => {
                Some(message.without_keys())
            }
            _ => None,
        };
        let is_sent = matches!(event, EventKind::Sent { .. });
        if let Some(Message::N3(datagram)) = &message {
            let volume = if is_sent {
                &mut self.sent
            } else {
                &mut self.received
            };
            volume.add(datagram, now);
        }
        let Some(paths) = &mut self.paths else {
            return match message {
                Some(Message::N3(datagram)) if !is_sent => Some((datagram, now)),
                _ => None,
            };
        };
        match (event, message) {
            (EventKind::Input(_), message) => {
                paths.handles(message, now);
                None
            }
            (EventKind::Sent { .. }, Some(message)) => paths.sent(&message, now),
            (EventKind::Reported(Event::Upf(report)), _) => paths.reported(report, now),
            _ => None,
        }
    }

    fn close(&mut self, add: Add<'_>) {
        let Self {
            received,
            sent,
            paths,
        } = self;
        for (volume, [packets, octets, lost, delay]) in [
            (
                received,
                [
                    Measurement::PacketsIn,
                    Measurement::OctetsIn,
                    Measurement::PacketsLostToUpf,
                    Measurement::DelayFromPhones,
                ],
            ),
            (
                sent,
                [
                    Measurement::PacketsOut,
                    Measurement::OctetsOut,
                    Measurement::PacketsLostFromUpf,
                    Measurement::DelayToPhones,
                ],
            ),
        ] {
            volume.close([packets, octets], add);
            add(lost, Part::Whole, volume.lost.close());
            for (slice, delays) in mem::take(&mut volume.delays) {
                if delays.packets > 0 {
                    let by = u128::from(delays.packets) * TENTH_OF_MILLISECOND;
                    let value = (rounded(delays.sum, by), delays.last);
                    add(delay, Part::Slice(slice), value);
                }
            }
        }
        if let Some(paths) = paths {
            paths.close(add);
        }
    }
}
