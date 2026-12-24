//! The rules of a session, and reports about them (TS 29.244 §7.5).
//!
//! A packet of a session goes through three steps. The packet detection rule
//! ([`CreatePdr`]) with the lowest precedence that matches picks the other rules: the
//! forwarding action rule ([`CreateFar`]), rules for quality of service ([`CreateQer`])
//! and usage reporting rules ([`CreateUrr`]). A buffering action rule ([`CreateBar`])
//! says how to buffer.
//!
//! In a rule that is changed, a field that is `None` or empty stays as it is.

use rusty_core_types::Qfi;

use super::{
    Addresses, ApplicationId, ApplyAction, BarId, BitRates, DestinationInterface,
    DownlinkDataServiceInformation, Dscp, FarId, GateStatus, LocalTunnel, MeasurementInformation,
    MeasurementMethod, ModificationFlags, NetworkInstance, OuterHeaderCreation, OuterHeaderRemoval,
    PdrId, PhoneAddress, PhoneTraffic, PredefinedRules, QerId, ReportingTriggers, SdfFilter,
    SourceInterface, Timer, Timestamp, Tunnel, TunnelPeer, UrrId, UsageInformation,
    UsageReportTrigger, Volume, VolumeMeasurement,
    element::{Conditions, Fault, ensure, tables},
};
use crate::gtpu::PagingPolicyIndicator;

tables! {
    /// A packet detection rule: which packets it is about, and what to do with them
    /// (TS 29.244 §7.5.2.2).
    CreatePdr {
        /// Number of the rule.
        56 Mandatory id: PdrId,
        /// Rules with a lower number are tried first.
        29 Mandatory precedence: u32,
        /// Which packets it is about.
        2 Mandatory detection: Pdi,
        /// Outer headers to take away.
        95 Conditional outer_header_removal: OuterHeaderRemoval,
        /// What to do with the packets. Needed unless a predefined rule says it.
        108 Conditional far: FarId,
        /// How to count them.
        81 Any urrs: UrrId,
        /// Which limits apply.
        109 Any qers: QerId,
        /// Predefined rules to use.
        106 Any predefined_rules: PredefinedRules,
    }

    /// Which packets a detection rule is about (TS 29.244 §7.5.2.2, table 2). All
    /// fields have to match.
    Pdi {
        /// Where the packets come from.
        20 Mandatory source: SourceInterface,
        /// Tunnel that they arrive in.
        21 Optional tunnel: LocalTunnel,
        /// Network that they come from.
        22 Optional network: NetworkInstance,
        /// Address of the phone.
        93 Extra phone: PhoneTraffic,
        /// Filters, one of which has to match.
        23 Extra filters: SdfFilter,
        /// Application that they belong to.
        24 Optional application: ApplicationId,
        /// Flows, one of which has to match.
        124 Extra flows: Qfi,
    }

    /// A forwarding action rule (TS 29.244 §7.5.2.3).
    CreateFar {
        /// Number of the rule.
        108 Mandatory id: FarId,
        /// What to do.
        44 Mandatory action: ApplyAction,
        /// Where to send packets to. Needed to forward them.
        4 Conditional forwarding: ForwardingParameters,
        /// How to buffer packets.
        88 Optional bar: BarId,
    }

    /// Where packets go to (TS 29.244 §7.5.2.3, table 2).
    ForwardingParameters {
        /// The side to send them to.
        42 Mandatory destination: DestinationInterface,
        /// The network to send them to.
        22 Optional network: NetworkInstance,
        /// The tunnel to put them in.
        84 Conditional outer_header: OuterHeaderCreation,
        /// How the outer header marks the packets for the network between.
        30 Conditional transport_level_marking: Dscp,
    }

    /// A rule for quality of service (TS 29.244 §7.5.2.5).
    CreateQer {
        /// Number of the rule.
        109 Mandatory id: QerId,
        /// Rules with the same number, also of other sessions, share their limits.
        28 Conditional correlation: u32,
        /// Whether packets may pass.
        25 Mandatory gate: GateStatus,
        /// The highest bit rates.
        26 Conditional maximum: BitRates,
        /// The bit rates that are kept free.
        27 Conditional guaranteed: BitRates,
        /// Flow to mark the packets with.
        124 Conditional qfi: Qfi,
        /// Whether the phone derives rules for the other direction from the packets.
        123 Conditional reflective: bool,
        /// Paging policy to mark the packets with.
        158 Conditional paging_policy: PagingPolicyIndicator,
        /// Time to measure bit rates over, in milliseconds.
        157 Optional averaging_window: u32,
    }

    /// A usage reporting rule (TS 29.244 §7.5.2.4).
    CreateUrr {
        /// Number of the rule.
        81 Mandatory id: UrrId,
        /// What to measure.
        62 Mandatory method: MeasurementMethod,
        /// When to report.
        37 Mandatory triggers: ReportingTriggers,
        /// Seconds between regular reports.
        64 Conditional period: u32,
        /// Report after this volume.
        31 Conditional volume_threshold: Volume,
        /// Stop after this volume.
        73 Conditional volume_quota: Volume,
        /// Report after so many seconds of use.
        32 Conditional time_threshold: u32,
        /// Stop after so many seconds of use.
        74 Conditional time_quota: u32,
        /// Seconds without packets after which a quota ends.
        71 Conditional quota_holding_time: u32,
        /// Seconds without packets after which time does not count.
        36 Conditional inactivity_detection_time: u32,
        /// Details of the measurement.
        100 Flags information: MeasurementInformation,
    }

    /// A buffering action rule (TS 29.244 §7.5.2.6).
    CreateBar {
        /// Number of the rule.
        88 Mandatory id: BarId,
        /// How many packets to buffer.
        140 Conditional packets: u8,
    }

    /// Changes of a packet detection rule (TS 29.244 §7.5.4.2).
    UpdatePdr {
        /// Number of the rule.
        56 Mandatory id: PdrId,
        /// Outer headers to take away.
        95 Conditional outer_header_removal: OuterHeaderRemoval,
        /// Rules with a lower number are tried first.
        29 Conditional precedence: u32,
        /// Which packets it is about. This replaces all that was there.
        2 Conditional detection: Pdi,
        /// What to do with the packets.
        108 Conditional far: FarId,
        /// How to count them. This replaces the list.
        81 Any urrs: UrrId,
        /// Which limits apply. This replaces the list.
        109 Any qers: QerId,
        /// Predefined rules to use from now on.
        106 Any activate: PredefinedRules,
        /// Predefined rules not to use any more.
        107 Any deactivate: PredefinedRules,
    }

    /// Changes of a forwarding action rule (TS 29.244 §7.5.4.3).
    UpdateFar {
        /// Number of the rule.
        108 Mandatory id: FarId,
        /// What to do.
        44 Conditional action: ApplyAction,
        /// Where to send packets to.
        11 Conditional forwarding: UpdateForwardingParameters,
        /// How to buffer packets.
        88 Conditional bar: BarId,
    }

    /// Changes of where packets go to (TS 29.244 §7.5.4.3, table 2).
    UpdateForwardingParameters {
        /// The side to send them to.
        42 Conditional destination: DestinationInterface,
        /// The network to send them to.
        22 Conditional network: NetworkInstance,
        /// The tunnel to put them in.
        84 Conditional outer_header: OuterHeaderCreation,
        /// How the outer header marks the packets for the network between.
        30 Conditional transport_level_marking: Dscp,
        /// Whether to mark the end of the packets in the old tunnel.
        49 Flags flags: ModificationFlags,
    }

    /// Changes of a rule for quality of service (TS 29.244 §7.5.4.5).
    UpdateQer {
        /// Number of the rule.
        109 Mandatory id: QerId,
        /// Rules with the same number, also of other sessions, share their limits.
        28 Conditional correlation: u32,
        /// Whether packets may pass.
        25 Conditional gate: GateStatus,
        /// The highest bit rates.
        26 Conditional maximum: BitRates,
        /// The bit rates that are kept free.
        27 Conditional guaranteed: BitRates,
        /// Flow to mark the packets with.
        124 Conditional qfi: Qfi,
        /// Whether the phone derives rules for the other direction from the packets.
        123 Conditional reflective: bool,
        /// Paging policy to mark the packets with.
        158 Conditional paging_policy: PagingPolicyIndicator,
        /// Time to measure bit rates over, in milliseconds.
        157 Optional averaging_window: u32,
    }

    /// Changes of a usage reporting rule (TS 29.244 §7.5.4.4).
    UpdateUrr {
        /// Number of the rule.
        81 Mandatory id: UrrId,
        /// What to measure.
        62 Conditional method: MeasurementMethod,
        /// When to report.
        37 Conditional triggers: ReportingTriggers,
        /// Seconds between regular reports.
        64 Conditional period: u32,
        /// Report after this volume.
        31 Conditional volume_threshold: Volume,
        /// Stop after this volume.
        73 Conditional volume_quota: Volume,
        /// Report after so many seconds of use.
        32 Conditional time_threshold: u32,
        /// Stop after so many seconds of use.
        74 Conditional time_quota: u32,
        /// Seconds without packets after which a quota ends.
        71 Conditional quota_holding_time: u32,
        /// Seconds without packets after which time does not count.
        36 Conditional inactivity_detection_time: u32,
        /// Details of the measurement.
        100 Flags information: MeasurementInformation,
    }

    /// Changes of a buffering action rule (TS 29.244 §7.5.4.11).
    UpdateBar {
        /// Number of the rule.
        88 Mandatory id: BarId,
        /// How many packets to buffer.
        140 Conditional packets: u8,
    }

    /// Changes of a buffering action rule in answer to a report (TS 29.244 §7.5.9.2).
    UpdateBarInReport {
        /// Number of the rule.
        88 Mandatory id: BarId,
        /// How long to buffer.
        47 Conditional duration: Timer,
        /// How many packets to buffer.
        140 Conditional packets: u8,
    }

    /// Removes a packet detection rule (TS 29.244 §7.5.4.6).
    RemovePdr {
        /// Number of the rule.
        56 Mandatory id: PdrId,
    }

    /// Removes a forwarding action rule (TS 29.244 §7.5.4.7).
    RemoveFar {
        /// Number of the rule.
        108 Mandatory id: FarId,
    }

    /// Removes a usage reporting rule (TS 29.244 §7.5.4.8).
    RemoveUrr {
        /// Number of the rule.
        81 Mandatory id: UrrId,
    }

    /// Removes a rule for quality of service (TS 29.244 §7.5.4.9).
    RemoveQer {
        /// Number of the rule.
        109 Mandatory id: QerId,
    }

    /// Removes a buffering action rule (TS 29.244 §7.5.4.12).
    RemoveBar {
        /// Number of the rule.
        88 Mandatory id: BarId,
    }

    /// Asks for a usage report now (TS 29.244 §7.5.4.10).
    QueryUrr {
        /// Number of the rule.
        81 Mandatory id: UrrId,
    }

    /// What the user plane function chose for a detection rule (TS 29.244 §7.5.3.2).
    CreatedPdr {
        /// Number of the rule.
        56 Mandatory id: PdrId,
        /// The tunnel that packets arrive in.
        21 Conditional tunnel: Tunnel,
        /// Address of the phone.
        93 Any phone: Addresses,
    }

    /// What was measured (TS 29.244 §7.5.5.2 and §7.5.8.3).
    UsageReport {
        /// Number of the rule.
        81 Mandatory id: UrrId,
        /// Number of the report. The first of a rule has 0.
        104 Mandatory sequence: u32,
        /// Why it was made.
        63 Mandatory trigger: UsageReportTrigger,
        /// When the measurement started. Needed to send, but some peers leave it out.
        75 Conditional start: Timestamp,
        /// When the measurement ended. Needed to send, but some peers leave it out.
        76 Conditional end: Timestamp,
        /// Traffic that was counted.
        66 Conditional volume: VolumeMeasurement,
        /// Seconds of use.
        67 Conditional duration: u32,
        /// When the first packet passed.
        69 Conditional first_packet: Timestamp,
        /// When the last packet passed.
        70 Conditional last_packet: Timestamp,
        /// Which part of the traffic it counts.
        90 Flags information: UsageInformation,
        /// Number of the request that asked for it.
        125 Conditional query: u32,
    }

    /// What was measured until the end of the session (TS 29.244 §7.5.7.2).
    FinalUsageReport {
        /// Number of the rule.
        81 Mandatory id: UrrId,
        /// Number of the report. The first of a rule has 0.
        104 Mandatory sequence: u32,
        /// Why it was made.
        63 Mandatory trigger: UsageReportTrigger,
        /// When the measurement started. Needed to send, but some peers leave it out.
        75 Conditional start: Timestamp,
        /// When the measurement ended. Needed to send, but some peers leave it out.
        76 Conditional end: Timestamp,
        /// Traffic that was counted.
        66 Conditional volume: VolumeMeasurement,
        /// Seconds of use.
        67 Conditional duration: u32,
        /// When the first packet passed.
        69 Conditional first_packet: Timestamp,
        /// When the last packet passed.
        70 Conditional last_packet: Timestamp,
        /// Which part of the traffic it counts.
        90 Flags information: UsageInformation,
    }

    /// Downlink data arrived that is not delivered (TS 29.244 §7.5.8.2).
    DownlinkDataReport {
        /// The detection rules that it matched.
        56 Several pdrs: PdrId,
        /// What the first packet looked like.
        45 Any information: DownlinkDataServiceInformation,
    }

    /// A tunnel peer answered that it does not know a tunnel (TS 29.244 §7.5.8.4).
    ErrorIndicationReport {
        /// Those tunnels, at the peer.
        21 Several tunnels: Tunnel,
    }

    /// Tunnel peers whose state changed (TS 29.244 §7.4.5.1.2 and §7.4.5.1.3).
    PathReport {
        /// The peers.
        103 Several peers: TunnelPeer,
    }
}

/// Without conditions beyond the table.
macro_rules! unconditional {
    ($($name:ident)*) => {$(impl Conditions for $name {})*};
}
pub(super) use unconditional;

unconditional! {
    UpdatePdr UpdateFar UpdateForwardingParameters UpdateQer UpdateUrr UpdateBar
    UpdateBarInReport CreateQer CreateBar RemovePdr RemoveFar RemoveUrr RemoveQer RemoveBar
    QueryUrr CreatedPdr DownlinkDataReport ErrorIndicationReport PathReport ForwardingParameters
}

impl Conditions for CreatePdr {
    fn check(&self) -> Result<(), Fault> {
        ensure(
            self.far.is_some() || !self.predefined_rules.is_empty(),
            Fault::conditional(108, "far"),
        )
    }
}

impl Conditions for Pdi {
    fn check(&self) -> Result<(), Fault> {
        // The network decides from which addresses to choose.
        let mut phones = self.phone.iter();
        let chosen = phones.any(|phone| matches!(phone.address, PhoneAddress::Choose(_)));
        ensure(
            !chosen || self.network.is_some(),
            Fault::conditional(22, "network"),
        )
    }
}

impl Conditions for CreateFar {
    fn check(&self) -> Result<(), Fault> {
        ensure(
            !self.action.contains(ApplyAction::FORW) || self.forwarding.is_some(),
            Fault::conditional(4, "forwarding"),
        )
    }
}

impl Conditions for CreateUrr {
    fn check(&self) -> Result<(), Fault> {
        let volume = self.method.contains(MeasurementMethod::VOLUM);
        let time = self.method.contains(MeasurementMethod::DURAT);
        let triggers = |trigger| self.triggers.contains(trigger);
        for (needed, there, id, name) in [
            (
                triggers(ReportingTriggers::PERIO),
                self.period.is_some(),
                64,
                "period",
            ),
            (
                triggers(ReportingTriggers::VOLTH) && volume,
                self.volume_threshold.is_some(),
                31,
                "volume_threshold",
            ),
            (
                triggers(ReportingTriggers::VOLQU) && volume,
                self.volume_quota.is_some(),
                73,
                "volume_quota",
            ),
            (
                triggers(ReportingTriggers::TIMTH) && time,
                self.time_threshold.is_some(),
                32,
                "time_threshold",
            ),
            (
                triggers(ReportingTriggers::TIMQU) && time,
                self.time_quota.is_some(),
                74,
                "time_quota",
            ),
            (
                triggers(ReportingTriggers::QUHTI),
                self.quota_holding_time.is_some(),
                71,
                "quota_holding_time",
            ),
        ] {
            ensure(!needed || there, Fault::conditional(id, name))?;
        }
        Ok(())
    }
}

/// Reports have the times that they are about (TS 29.244 §7.5.8.3). Some peers leave the
/// start out, as the captured messages in the tests show.
fn has_times(start: Option<Timestamp>, end: Option<Timestamp>) -> Result<(), Fault> {
    ensure(start.is_some(), Fault::conditional(75, "start"))?;
    ensure(end.is_some(), Fault::conditional(76, "end"))
}

impl Conditions for UsageReport {
    fn check_written(&self) -> Result<(), Fault> {
        has_times(self.start, self.end)
    }
}

impl Conditions for FinalUsageReport {
    fn check_written(&self) -> Result<(), Fault> {
        has_times(self.start, self.end)
    }
}
