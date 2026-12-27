//! Keeps packets for a phone that no gNB serves at the moment (TS 29.244 §5.2.3.1 and §5.2.4),
//! and tells the SMF about them.

use alloc::{boxed::Box, collections::BTreeSet, vec, vec::Vec};

use rusty_core_codec::{
    gtpu::{Downlink, PduSessionContainer},
    pfcp::{
        Body, DownlinkDataReport, DownlinkDataServiceInformation, FarId, PdrId,
        ReportResponseFlags, ReportType, Seid, SessionReportRequest, SourceInterface,
        delivery::Failure,
    },
    traffic::{Example, IpPacket},
};
use rusty_core_node::Ctx;
use rusty_core_types::Qfi;
use serde::{Deserialize, Serialize};

use crate::{
    DropReason, Event, Purpose, Upf,
    filter::Way,
    forwarding::{Decision, UserPacket},
};

/// How many messages wait for one session. More are dropped. This is our choice.
const MAX_WAITING: usize = 32;

/// How much memory the packets of all sessions may take, or phones that nobody can reach would fill
/// it. In octets, enough for the full buffers of about 1,300 phones with packets of 1,500 octets.
const MAX_IN_TOTAL: u64 = 64 << 20;

/// What a packet that waits costs besides its content, rounded up.
const OVERHEAD: u64 = 100;

/// The packets of a session that wait.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Buffer {
    /// The oldest first.
    waiting: Vec<Waiting>,
    /// What the SMF knows already.
    reported: BTreeSet<DownlinkData>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Waiting {
    /// The detection rule that it matched. It is not looked for again (TS 29.244 §5.2.4.2).
    pdr: PdrId,
    /// The flow that another UPF named. Its marks for reflective quality of service and for paging are not
    /// kept, because no rule of the SMF sets them.
    flow: Option<Qfi>,
    packet: IpPacket,
}

impl Waiting {
    /// In octets.
    fn memory(&self) -> u64 {
        self.packet.octets.len() as u64 + OVERHEAD
    }
}

/// Each flow of a forwarding rule is reported once (TS 29.244 §5.2.3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct DownlinkData {
    pub(crate) far: FarId,
    pub(crate) flow: Option<Qfi>,
}

impl Upf {
    /// Keeps a packet that matched this detection rule. Tells the SMF, if it wants that and does
    /// not know it yet.
    pub(crate) fn buffer(
        &mut self,
        id: Seid,
        pdr: PdrId,
        (data, notifies): (DownlinkData, bool),
        packet: &UserPacket<'_>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.sessions.get_mut(&id) else {
            return;
        };
        let buffer = session.buffer.get_or_insert_default();
        let is_new = notifies && buffer.reported.insert(data);
        let amount = packet.amount();
        let memory = self.waiting + packet.octets.len() as u64 + OVERHEAD;
        if buffer.waiting.len() >= MAX_WAITING {
            self.drop(Some(id), DropReason::BufferFull, amount, ctx);
        } else if memory > MAX_IN_TOTAL {
            self.drop(Some(id), DropReason::AllBuffersFull, amount, ctx);
        } else {
            let flow = packet.flow(Way::Downlink);
            let packet = IpPacket {
                octets: packet.octets.to_vec(),
                stands_for: packet.stands_for.map(Example::at_once),
            };
            buffer.waiting.push(Waiting { pdr, flow, packet });
            self.waiting = memory;
            ctx.emit(|| Event::Buffered {
                session: id,
                amount,
            });
        }
        if is_new {
            self.report(id, pdr, data, ctx);
        }
    }

    fn report(&mut self, id: Seid, pdr: PdrId, data: DownlinkData, ctx: &mut Ctx<'_, Self>) {
        let information = data.flow.map(|flow| DownlinkDataServiceInformation {
            code_point: None,
            qfi: Some(flow),
        });
        let request = SessionReportRequest {
            kind: ReportType::DLDR,
            downlink_data: Some(DownlinkDataReport {
                pdrs: vec![pdr],
                information: information.into_iter().collect(),
            }),
            usage: Vec::new(),
            error_indication: None,
            more_reports: None,
        };
        self.send_report(id, request, Purpose::Report(id, data), ctx);
    }

    pub(crate) fn send_report(
        &mut self,
        id: Seid,
        request: SessionReportRequest,
        purpose: Purpose,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.sessions.get(&id) else {
            return;
        };
        let (smf, remote) = (session.smf(), session.remote());
        if let Err(error) = (self.delivery).request(smf, Some(remote), request, purpose, ctx) {
            ctx.emit(|| Event::NotSent(error));
        }
    }

    /// The SMF answered a report, or did not. If it does not accept, the next packet is reported
    /// again.
    pub(crate) fn report_answered(
        &mut self,
        id: Seid,
        data: DownlinkData,
        result: Result<Body, Failure>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.sessions.get_mut(&id) else {
            return;
        };
        match result {
            // It cannot change how the UPF buffers, because the UPF does not announce that.
            Ok(Body::SessionReportResponse(response)) if response.cause.is_accepted() => {
                // The flow still counts as reported. An SMF that wants to hear about the next
                // packet changes the rule.
                if response.flags.contains(ReportResponseFlags::DROBU) {
                    self.give_up_buffered(id, ctx);
                }
            }
            Ok(_) | Err(_) => {
                if let Some(buffer) = &mut session.buffer {
                    buffer.reported.remove(&data);
                }
                ctx.emit(|| Event::NotReported(id));
            }
        }
    }

    /// The SMF changed these forwarding rules. Does what the rules of the session want now with
    /// the packets that wait. What arrives next is reported
    /// again, but not what waits already, even if the SMF did not ask for reports before.
    pub(crate) fn rules_changed(&mut self, id: Seid, fars: &[FarId], ctx: &mut Ctx<'_, Self>) {
        let session = self.sessions.get_mut(&id);
        let Some(buffer) = session.and_then(|session| session.buffer.as_mut()) else {
            return;
        };
        buffer.reported.retain(|data| !fars.contains(&data.far));
        let mut still_waiting = Vec::new();
        for waiting in core::mem::take(&mut buffer.waiting) {
            let Some(session) = self.sessions.get(&id) else {
                return;
            };
            let container = waiting.flow.map(Downlink::new);
            let packet = UserPacket {
                container: container.map(PduSessionContainer::Downlink),
                ..UserPacket::from(&waiting.packet)
            };
            let pdr = session.rules().pdrs.get(&waiting.pdr);
            let from_smf =
                pdr.is_some_and(|pdr| pdr.detection.source == SourceInterface::CpFunction);
            let decision = pdr.ok_or(DropReason::Rule);
            let sent = match decision.and_then(|pdr| session.decide(pdr, Way::Downlink, &packet)) {
                Ok(Decision::Buffer(..)) => {
                    still_waiting.push(waiting);
                    continue;
                }
                Ok(Decision::Forward(orders)) => self.send(&orders, &packet, ctx),
                Err(reason) => Err(reason),
            };
            let amount = packet.amount();
            self.waiting -= waiting.memory();
            match sent {
                // What the SMF says to the phone is no traffic, see `Upf::forward`.
                Ok(()) if from_smf => {}
                Ok(()) => self.count_forwarded(id, waiting.pdr, (Way::Downlink, amount), ctx),
                Err(reason) => self.drop(Some(id), reason, amount, ctx),
            }
        }
        if let Some(session) = self.sessions.get_mut(&id)
            && let Some(buffer) = &mut session.buffer
        {
            buffer.waiting = still_waiting;
            if *buffer.as_ref() == Buffer::default() {
                session.buffer = None;
            }
        }
    }

    /// Drops the packets that wait. The session stays as it is.
    pub(crate) fn give_up_buffered(&mut self, id: Seid, ctx: &mut Ctx<'_, Self>) {
        let session = self.sessions.get_mut(&id);
        let buffer: Option<&mut Box<Buffer>> = session.and_then(|it| it.buffer.as_mut());
        let waiting = buffer.map(|buffer| core::mem::take(&mut buffer.waiting));
        for waiting in waiting.into_iter().flatten() {
            self.waiting -= waiting.memory();
            let amount = UserPacket::from(&waiting.packet).amount();
            self.drop(Some(id), DropReason::NotWanted, amount, ctx);
        }
    }
}
