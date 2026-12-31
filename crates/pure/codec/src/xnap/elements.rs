//! What the messages between gNBs carry (TS 38.423 §9.2), as far as NGAP has nothing that is encoded
//! alike.

use alloc::vec::Vec;

use oxirush_aper::Writer;
use rusty_core_types::{PduSessionId, Plmn, Qfi, Snssai};
use serde::{Deserialize, Serialize};

use super::Cause;
use crate::{
    ngap::{
        AmfUeNgapId, ChainingCount, Criticality, GlobalGnbId, KGnb, PlmnSupport, QosFlow,
        RanUeNgapId, SupportedTa, Transfer, Tunnel, TunnelAddress, UeSecurityCapabilities,
        VisitedCell,
        aper::{
            Aper, Decoder, Read, Unreadable, Write, begin_sequence, write_bits, write_extension,
            write_list,
        },
        elements::{encode, message_list},
        handover::{MAX_CELLS, NgRanCell, read_listed_flows, write_listed_flows},
        session::{MAX_FLOWS, MAX_SESSIONS, PriorityRange},
    },
    session::{Ambr, CheckedRates, SecurityPolicy, SessionType, SliceRates, TrafficProtection},
};

/// `maxnoofsupportedTACs`, and the other limits of TS 38.423 §9.3.7.
const MAX_TRACKING_AREAS: usize = 256;
/// `maxnoofsupportedPLMNs`.
const MAX_PLMNS: usize = 12;
/// `maxnoofSliceItems`.
const MAX_SLICES: usize = 1024;
/// `maxnoofDRBs`.
pub(super) const MAX_BEARERS: usize = 32;
/// `maxnoofAMFRegions`.
const MAX_AMF_REGIONS: usize = 16;

/// The priority of a flow (TS 38.423 §9.2.3.7), which NGAP does not number from 0.
pub(super) const PRIORITIES: PriorityRange = PriorityRange {
    lowest: 0,
    is_extensible: true,
};

/// The number that a gNB gives a phone when it talks to another gNB about it (TS 38.423 §9.2.3.16).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub struct UeXnapId(pub u32);

impl Aper for UeXnapId {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        RanUeNgapId::read(from).map(|RanUeNgapId(id)| Self(id))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        RanUeNgapId(self.0).write(to)
    }
}

/// The gNB that sends the message, or another one that it names (TS 38.423 §9.2.2.3). A 4G base station is not implemented and
/// counts as not understood.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Sender(pub GlobalGnbId);

impl Aper for Sender {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        GlobalGnbId::read_among(from, 2).map(Self)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        self.0.write_among(to, 2)
    }
}

/// The tracking areas that a gNB serves, 1 to 256, each with 1 to 12 networks and their slices
/// (TS 38.423 §9.2.3.20).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackingAreas(pub Vec<SupportedTa>);

/// `TAISupport-Item`.
struct TrackingArea(SupportedTa);
/// `BroadcastPLMNinTAISupport-Item`, whose slices have no `SEQUENCE` around each, unlike in NGAP.
struct Network(PlmnSupport);

impl Aper for TrackingAreas {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let areas = from.list(MAX_TRACKING_AREAS)?.into_iter();
        Ok(Self(areas.map(|TrackingArea(area)| area).collect()))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let areas: Vec<_> = self.0.iter().cloned().map(TrackingArea).collect();
        write_list(&areas, MAX_TRACKING_AREAS, to)
    }
}

impl Aper for TrackingArea {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            let tac = Aper::read(from)?;
            let plmns = from.list(MAX_PLMNS)?.into_iter();
            Ok(Self(SupportedTa {
                tac,
                plmns: plmns.map(|Network(plmn)| plmn).collect(),
            }))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.0.tac.write(to)?;
        let plmns: Vec<_> = self.0.plmns.iter().cloned().map(Network).collect();
        write_list(&plmns, MAX_PLMNS, to)
    }
}

impl Aper for Network {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self(PlmnSupport {
                plmn: Aper::read(from)?,
                slices: from.list(MAX_SLICES)?,
            }))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.0.plmn.write(to)?;
        write_list(&self.0.slices, MAX_SLICES, to)
    }
}

/// A group of AMFs that a gNB is connected to (TS 38.423 §9.2.3.83).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AmfRegion {
    /// Their network.
    pub plmn: Plmn,
    /// The number of the group.
    pub region: u8,
}

impl Aper for AmfRegion {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                plmn: Aper::read(from)?,
                region: u8::try_from(from.bits(8)?).map_err(|_| Unreadable::Malformed)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.plmn.write(to)?;
        write_bits(self.region.into(), 8, to)
    }
}

message_list! {
    AmfRegion, MAX_AMF_REGIONS;
    AdmittedSession, MAX_SESSIONS;
    RefusedSession, MAX_SESSIONS;
}

/// The cells where a phone was, the latest first, 1 to 16 (TS 38.423 §9.2.3.64).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History(pub Vec<VisitedCell>);

/// `LastVisitedCell-Item`. A cell of 5G is encoded as in NGAP, and in octets of its own.
struct HistoryItem(VisitedCell);

impl Aper for History {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let cells = from.list(MAX_CELLS)?.into_iter();
        Ok(Self(cells.map(|HistoryItem(cell)| cell).collect()))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let cells: Vec<_> = self.0.iter().copied().map(HistoryItem).collect();
        write_list(&cells, MAX_CELLS, to)
    }
}

impl Aper for HistoryItem {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        if from.choice(4)? != 0 {
            return Err(Unreadable::NotUnderstood);
        }
        let Transfer(cell) = Aper::read(from)?;
        let (NgRanCell(cell), not_understood) = Decoder::whole(&cell)?;
        from.not_understood.extend(not_understood);
        Ok(Self(cell))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(0, 5, false);
        Transfer(encode(&NgRanCell(self.0))?).write(to)
    }
}

/// All that the new gNB needs to serve a phone (TS 38.423 §9.1.1.1).
///
/// It drops the priorities for choosing a radio frequency. Restrictions on where the phone may
/// go and orders to report its place are not implemented and count as not understood, because a gNB
/// that dropped them would do what the network forbids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UeContext {
    /// The number that the AMF gave the phone.
    pub amf_ue_id: AmfUeNgapId,
    /// The address of the AMF as the old gNB reaches it.
    pub amf_address: TunnelAddress,
    /// The algorithms that the phone supports.
    pub security_capabilities: UeSecurityCapabilities,
    /// The key that the old gNB made for the new cell, `K_NG-RAN*` (TS 33.501 §6.9.2.3.2).
    pub key: KGnb,
    /// Which key of the AMF that one comes from.
    pub chaining_count: ChainingCount,
    /// The most that all sessions of the phone may use together.
    pub ambr: Ambr,
    /// The sessions, 1 to 256. So a phone without any cannot be handed over like this.
    pub sessions: Vec<SessionToSetUp>,
    /// What the old gNB says about the radio (`HandoverPreparationInformation`, TS 38.331
    /// §11.2.2).
    pub rrc: Transfer,
    /// The most that the phone may use in some slices.
    pub slice_rates: Option<SliceRates>,
}

/// The algorithms in the order that NGAP has, or that `XnAP` has: there is one bit between them,
/// and what falls off at one end comes back at the other (TS 38.423 §9.2.3.49).
fn rotated(algorithms: UeSecurityCapabilities, rotate: fn(u16) -> u16) -> UeSecurityCapabilities {
    UeSecurityCapabilities {
        nr_encryption: rotate(algorithms.nr_encryption),
        nr_integrity: rotate(algorithms.nr_integrity),
        eutra_encryption: rotate(algorithms.eutra_encryption),
        eutra_integrity: rotate(algorithms.eutra_integrity),
    }
}

/// The algorithms that a phone supports (TS 38.423 §9.2.3.49).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Algorithms(pub UeSecurityCapabilities);

impl Aper for Algorithms {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Ok(Self(rotated(Aper::read(from)?, |bits| bits.rotate_left(1))))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        rotated(self.0, |bits| bits.rotate_right(1)).write(to)
    }
}

/// Reads `AS-SecurityInformation` (TS 38.423 §9.2.3.50).
pub(super) fn read_radio_key(from: &mut Decoder<'_>) -> Read<(KGnb, ChainingCount)> {
    from.sequence(|from, []| {
        let key = Aper::read(from)?;
        let count = u8::try_from(from.reader.unsigned(0, 7, false)?).ok();
        let count = count.and_then(|count| ChainingCount::try_from(count).ok());
        Ok((key, count.ok_or(Unreadable::Malformed)?))
    })
}

/// Writes what [`read_radio_key`] reads.
pub(super) fn write_radio_key(key: &KGnb, count: ChainingCount, to: &mut Writer<'_>) -> Write {
    begin_sequence(to, []);
    key.write(to)?;
    Ok(to.unsigned(count.get().into(), 0, 7, false)?)
}

impl Aper for UeContext {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let fields = |from: &mut Decoder<'_>, present: [bool; 3]| {
            let [has_frequency, has_reports, has_restrictions] = present;
            let amf_ue_id = Aper::read(from)?;
            from.choice(1)?;
            let amf_address = Aper::read(from)?;
            let security_capabilities = Algorithms::read(from)?.0;
            let (key, chaining_count) = read_radio_key(from)?;
            if has_frequency {
                from.reader.unsigned(1, 256, false)?;
            }
            let context = Self {
                amf_ue_id,
                amf_address,
                security_capabilities,
                key,
                chaining_count,
                ambr: Aper::read(from)?,
                sessions: from.list(MAX_SESSIONS)?,
                rrc: Aper::read(from)?,
                slice_rates: None,
            };
            if has_reports || has_restrictions {
                return Err(Unreadable::NotUnderstood);
            }
            Ok(context)
        };
        let (context, slice_rates) = from.sequence_with_extension(SLICE_RATES, fields)?;
        Ok(Self {
            slice_rates,
            ..context
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        for is_present in [false, false, false, false, self.slice_rates.is_some()] {
            to.bit(is_present);
        }
        self.amf_ue_id.write(to)?;
        to.index(0, 2, false);
        self.amf_address.write(to)?;
        Algorithms(self.security_capabilities).write(to)?;
        write_radio_key(&self.key, self.chaining_count, to)?;
        self.ambr.write(to)?;
        write_list(&self.sessions, MAX_SESSIONS, to)?;
        self.rrc.write(to)?;
        match &self.slice_rates {
            Some(rates) => write_extension(SLICE_RATES, Criticality::Ignore, rates, to),
            None => Ok(()),
        }
    }
}

/// A session that the new gNB has to set up (TS 38.423 §9.2.1.1).
///
/// These are dropped, because the gNB may do without them: the tunnel to the old gNB, the part of the
/// network that the UPF is in, and which bearers of the old gNB the flows use (§8.2.1.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionToSetUp {
    /// The session.
    pub session: PduSessionId,
    /// Its slice.
    pub slice: Snssai,
    /// The most that its flows may use together.
    pub ambr: Option<Ambr>,
    /// Where the gNB sends what the phone sends.
    pub uplink: Tunnel,
    /// What the session carries.
    pub session_type: SessionType,
    /// How the radio protects its packets, as the SMF decided it.
    pub security: Option<SecurityPolicy>,
    /// Its flows, 1 to 64.
    pub flows: Vec<QosFlow>,
    /// Those whose packets to the phone the old gNB would forward (§9.2.1.17), at most 64.
    pub forwarding: Vec<Qfi>,
}

/// `id-MaxIPrate-DL`.
const RATE_DOWNLINK: u16 = 114;

/// `id-UESliceMaximumBitRateList`.
pub(super) const SLICE_RATES: u16 = 358;

/// `SecurityIndication` (TS 38.423 §9.2.3.52), in which the rates are a SEQUENCE of their own.
pub(super) struct Policy(pub(super) SecurityPolicy);

/// `MaximumIPdatarate`.
struct Rates(CheckedRates);

impl Aper for Policy {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_rates]| {
            Ok(Self(SecurityPolicy {
                wanted: TrafficProtection {
                    integrity: Aper::read(from)?,
                    ciphering: Aper::read(from)?,
                },
                rates: from.optional(has_rates)?.map(|Rates(rates)| rates),
            }))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let Self(policy) = self;
        begin_sequence(to, [policy.rates.is_some()]);
        policy.wanted.integrity.write(to)?;
        policy.wanted.ciphering.write(to)?;
        (policy.rates.iter()).try_for_each(|rates| Rates(*rates).write(to))
    }
}

impl Aper for Rates {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let (uplink, downlink) =
            from.sequence_with_extension(RATE_DOWNLINK, |from, []| Aper::read(from))?;
        Ok(Self(CheckedRates::read(uplink, downlink)))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let downlink = self.0.other_downlink();
        to.bit(false);
        to.bit(downlink.is_some());
        self.0.uplink.write(to)?;
        match downlink {
            Some(rate) => write_extension(RATE_DOWNLINK, Criticality::Ignore, &rate, to),
            None => Ok(()),
        }
    }
}

/// `QoSFlowsToBeSetup-Item`.
struct Flow(QosFlow);

impl Aper for Flow {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        QosFlow::read_with(from, PRIORITIES).map(Self)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        self.0.write_with(PRIORITIES, to)
    }
}

/// `QoSFLowsToBeForwarded-Item`: a flow whose packets the old gNB would forward.
struct OfferedFlow(Qfi);

impl Aper for OfferedFlow {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            let flow = Aper::read(from)?;
            // What goes to the phone, and what comes from it, which is ignored (§9.2.1.17). Each can
            // only be "proposed".
            from.enumerated(1, 0)?;
            from.enumerated(1, 0)?;
            Ok(Self(flow))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.0.write(to)?;
        to.index(0, 1, true);
        to.index(0, 1, true);
        Ok(())
    }
}

/// Reads `DataforwardingandOffloadingInfofromSource` (TS 38.423 §9.2.1.17).
pub(super) fn read_forwarding_offer(from: &mut Decoder<'_>) -> Read<Vec<Qfi>> {
    from.sequence(|from, [has_mapping]| {
        let flows = from.list(MAX_FLOWS)?.into_iter();
        if has_mapping {
            for _ in 0..from.reader.size(1, MAX_BEARERS)? {
                skip_bearer(from)?;
            }
        }
        Ok(flows.map(|OfferedFlow(flow)| flow).collect())
    })
}

/// Writes what [`read_forwarding_offer`] reads, and nothing for no flows.
pub(super) fn write_forwarding_offer(flows: &[Qfi], to: &mut Writer<'_>) -> Write {
    if flows.is_empty() {
        return Ok(());
    }
    begin_sequence(to, [false]);
    let offered: Vec<_> = flows.iter().copied().map(OfferedFlow).collect();
    write_list(&offered, MAX_FLOWS, to)
}

/// Reads past `DRBToQoSFlowMapping-Item`: a bearer, its flows, and how it works.
fn skip_bearer(from: &mut Decoder<'_>) -> Read<()> {
    from.sequence(|from, [has_mode]| {
        from.reader.unsigned(1, 32, true)?;
        for _ in 0..from.reader.size(1, MAX_FLOWS)? {
            from.sequence(|from, [has_direction]| {
                Qfi::read(from)?;
                if has_direction {
                    from.enumerated(2, 0)?;
                }
                Ok(())
            })?;
        }
        if has_mode {
            from.enumerated(4, 0)?;
        }
        Ok(())
    })
}

impl Aper for SessionToSetUp {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(
            |from,
             [
                has_ambr,
                has_downlink,
                has_security,
                has_instance,
                has_forwarding,
            ]| {
                let session = Aper::read(from)?;
                let slice = Aper::read(from)?;
                let ambr = from.optional(has_ambr)?;
                let uplink = Aper::read(from)?;
                from.optional::<Tunnel>(has_downlink)?;
                let security = from.optional(has_security)?.map(|Policy(policy)| policy);
                let session_type = Aper::read(from)?;
                if has_instance {
                    from.reader.unsigned(1, 256, true)?;
                }
                let flows = from.list(MAX_FLOWS)?.into_iter();
                let forwarding = if has_forwarding {
                    read_forwarding_offer(from)?
                } else {
                    Vec::new()
                };
                Ok(Self {
                    session,
                    slice,
                    ambr,
                    uplink,
                    session_type,
                    security,
                    flows: flows.map(|Flow(flow)| flow).collect(),
                    forwarding,
                })
            },
        )
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let has_forwarding = !self.forwarding.is_empty();
        let has_security = self.security.is_some();
        let present = [
            self.ambr.is_some(),
            false,
            has_security,
            false,
            has_forwarding,
        ];
        begin_sequence(to, present);
        self.session.write(to)?;
        self.slice.write(to)?;
        self.ambr.iter().try_for_each(|ambr| ambr.write(to))?;
        self.uplink.write(to)?;
        (self.security.iter()).try_for_each(|policy| Policy(*policy).write(to))?;
        self.session_type.write(to)?;
        let flows: Vec<_> = self.flows.iter().copied().map(Flow).collect();
        write_list(&flows, MAX_FLOWS, to)?;
        write_forwarding_offer(&self.forwarding, to)
    }
}

/// Where the new gNB wants the packets to a phone that still reach the old one (TS 38.423
/// §9.2.1.16).
///
/// It drops the tunnels for what the phone sent and for single bearers, because
/// [`SessionToSetUp`] does not offer those.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forwarding {
    /// The flows whose packets it wants, 1 to 64.
    pub flows: Vec<Qfi>,
    /// The tunnel for the packets of all these flows, as the UPF sends them. Without it, the old gNB
    /// cannot forward any.
    pub downlink: Option<Tunnel>,
}

impl Aper for Forwarding {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_downlink, has_uplink, has_bearers]| {
            let flows = read_listed_flows(from)?;
            let downlink = from.optional(has_downlink)?;
            from.optional::<Tunnel>(has_uplink)?;
            if has_bearers {
                for _ in 0..from.reader.size(1, MAX_BEARERS)? {
                    skip_bearer_tunnels(from)?;
                }
            }
            Ok(Self { flows, downlink })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.downlink.is_some(), false, false]);
        write_listed_flows(&self.flows, to)?;
        self.downlink.iter().try_for_each(|tunnel| tunnel.write(to))
    }
}

/// Reads past `DataForwardingResponseDRBItem`: a bearer and its tunnels.
fn skip_bearer_tunnels(from: &mut Decoder<'_>) -> Read<()> {
    from.sequence(|from, [has_downlink, has_uplink]| {
        from.reader.unsigned(1, 32, true)?;
        from.optional::<Tunnel>(has_downlink)?;
        from.optional::<Tunnel>(has_uplink)?;
        Ok(())
    })
}

/// A session that the new gNB takes over (TS 38.423 §9.2.1.2).
///
/// Whether it keeps the tunnel of the old gNB answers an offer that [`SessionToSetUp`] cannot make.
/// It counts as not understood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmittedSession {
    /// The session.
    pub session: PduSessionId,
    /// The flows that the new gNB takes over, 1 to 64.
    pub flows: Vec<Qfi>,
    /// Those that it does not, and why, at most 64.
    pub failed_flows: Vec<(Qfi, Option<Cause>)>,
    /// Which packets the old gNB forwards, and where to.
    pub forwarding: Option<Forwarding>,
}

/// `QoSFlowwithCause-Item`.
pub(super) struct FailedFlow(pub(super) Qfi, pub(super) Option<Cause>);

impl Aper for FailedFlow {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_cause]| Ok(Self(Aper::read(from)?, from.optional(has_cause)?)))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.1.is_some()]);
        self.0.write(to)?;
        self.1.iter().try_for_each(|cause| cause.write(to))
    }
}

impl Aper for AdmittedSession {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            let session = Aper::read(from)?;
            from.sequence(|from, [keeps_tunnel, has_failed, has_forwarding]| {
                if keeps_tunnel {
                    return Err(Unreadable::NotUnderstood);
                }
                let flows = read_listed_flows(from)?;
                let failed = if has_failed {
                    from.list(MAX_FLOWS)?
                } else {
                    Vec::new()
                };
                let forwarding = from.optional(has_forwarding)?;
                let failed = failed.into_iter();
                Ok(Self {
                    session,
                    flows,
                    failed_flows: failed
                        .map(|FailedFlow(flow, cause)| (flow, cause))
                        .collect(),
                    forwarding,
                })
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.session.write(to)?;
        let has_failed = !self.failed_flows.is_empty();
        begin_sequence(to, [false, has_failed, self.forwarding.is_some()]);
        write_listed_flows(&self.flows, to)?;
        if has_failed {
            let failed = self.failed_flows.iter();
            let failed: Vec<_> = (failed.map(|(flow, cause)| FailedFlow(*flow, *cause))).collect();
            write_list(&failed, MAX_FLOWS, to)?;
        }
        (self.forwarding.iter()).try_for_each(|forwarding| forwarding.write(to))
    }
}

/// A session that the new gNB does not take over (TS 38.423 §9.2.1.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RefusedSession {
    /// The session.
    pub session: PduSessionId,
    /// Why.
    pub cause: Option<Cause>,
}

impl Aper for RefusedSession {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_cause]| {
            Ok(Self {
                session: Aper::read(from)?,
                cause: from.optional(has_cause)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.cause.is_some()]);
        self.session.write(to)?;
        self.cause.iter().try_for_each(|cause| cause.write(to))
    }
}
