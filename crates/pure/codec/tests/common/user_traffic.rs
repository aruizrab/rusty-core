//! One message of every kind for user traffic, with every field that it can have.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use rusty_core_codec::{
    gtpu::{self, Downlink, Packet, PagingPolicyIndicator, PduSessionContainer, Times, Uplink},
    pfcp::*,
};
use rusty_core_types::{Qfi, Teid};

const V4: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
const V6: Ipv6Addr = Ipv6Addr::new(0x2001, 0xDB8, 0, 0, 0, 0, 0, 1);
const NOW: Timestamp = Timestamp::from_unix(1_800_000_000);

fn node() -> NodeId {
    NodeId::Name("upf.example".into())
}

fn network() -> NetworkInstance {
    NetworkInstance(b"\x08internet".into())
}

fn qfi() -> Qfi {
    Qfi::new(9).unwrap()
}

fn paging_policy() -> PagingPolicyIndicator {
    PagingPolicyIndicator::new(5).unwrap()
}

fn tunnel() -> Tunnel {
    Tunnel {
        teid: Teid(0x0102_0304),
        addresses: Addresses::Both(V4, V6),
    }
}

fn session() -> FSeid {
    FSeid {
        seid: Seid(0x0102_0304_0506_0708),
        addresses: Addresses::Both(V4, V6),
    }
}

fn detection(tunnel: LocalTunnel, address: PhoneAddress) -> Pdi {
    Pdi {
        source: SourceInterface::Access,
        tunnel: Some(tunnel),
        network: Some(network()),
        phone: vec![PhoneTraffic {
            direction: Direction::Source,
            address,
        }],
        filters: vec![SdfFilter {
            flow_description: Some("permit out ip from any to assigned".into()),
            traffic_class: Some(0xB8FC),
            security_parameter_index: Some(1),
            flow_label: Some(0xF_FFFF),
            id: Some(7),
        }],
        application: Some(ApplicationId(b"video".into())),
        flows: vec![qfi()],
    }
}

fn create_pdrs() -> Vec<CreatePdr> {
    let given = detection(
        LocalTunnel::Given(tunnel()),
        PhoneAddress::Given(Addresses::Both(V4, V6)),
    );
    let choose = detection(
        LocalTunnel::Choose {
            family: Family::Both,
            same_as: Some(3),
        },
        PhoneAddress::Choose(Family::Both),
    );
    let pdrs = [given, choose].into_iter().zip(1..);
    let pdrs = pdrs.map(|(detection, id)| CreatePdr {
        id: PdrId(id),
        precedence: 100,
        detection,
        outer_header_removal: Some(OuterHeaderRemoval::GtpUdpIp),
        far: Some(FarId(1)),
        urrs: vec![UrrId(1)],
        qers: vec![QerId(1), QerId(2)],
        predefined_rules: vec![PredefinedRules(b"default".into())],
    });
    pdrs.collect()
}

fn create_fars() -> Vec<CreateFar> {
    vec![
        CreateFar {
            id: FarId(1),
            action: ApplyAction::FORW,
            forwarding: Some(ForwardingParameters {
                destination: DestinationInterface::Access,
                network: Some(network()),
                outer_header: Some(OuterHeaderCreation(tunnel())),
                transport_level_marking: Some(Dscp(46)),
            }),
            bar: Some(BarId(1)),
        },
        CreateFar {
            id: FarId(2),
            action: ApplyAction::BUFF | ApplyAction::NOCP | ApplyAction::BDPN | ApplyAction::DDPN,
            forwarding: None,
            bar: Some(BarId(1)),
        },
    ]
}

fn create_urrs() -> Vec<CreateUrr> {
    let volume = Volume {
        total: Some(3000),
        uplink: Some(1000),
        downlink: Some(2000),
    };
    vec![CreateUrr {
        id: UrrId(1),
        method: MeasurementMethod::VOLUM | MeasurementMethod::DURAT,
        triggers: all(ReportingTriggers::ALL),
        period: Some(60),
        volume_threshold: Some(volume),
        volume_quota: Some(volume),
        time_threshold: Some(30),
        time_quota: Some(40),
        quota_holding_time: Some(50),
        inactivity_detection_time: Some(10),
        information: MeasurementInformation::MNOP | MeasurementInformation::ISTM,
    }]
}

fn create_qers() -> Vec<CreateQer> {
    vec![CreateQer {
        id: QerId(1),
        correlation: Some(1),
        gate: GateStatus {
            uplink_open: true,
            downlink_open: false,
        },
        maximum: Some(BitRates {
            uplink: 0xFF_FFFF_FFFF,
            downlink: 1_000_000,
        }),
        guaranteed: Some(BitRates {
            uplink: 64,
            downlink: 128,
        }),
        qfi: Some(qfi()),
        reflective: Some(true),
        paging_policy: Some(paging_policy()),
        averaging_window: Some(2000),
    }]
}

fn create_bar() -> CreateBar {
    CreateBar {
        id: BarId(1),
        packets: Some(20),
    }
}

/// All of these flags together.
fn all<T: Copy + Default + std::ops::BitOr<Output = T>>(flags: &[(&str, T)]) -> T {
    flags
        .iter()
        .fold(T::default(), |all, (_, flag)| all | *flag)
}

fn created_pdrs() -> Vec<CreatedPdr> {
    vec![CreatedPdr {
        id: PdrId(1),
        tunnel: Some(tunnel()),
        phone: vec![Addresses::V4(V4)],
    }]
}

fn usage() -> Vec<UsageReport> {
    let volume = Volume {
        total: Some(3000),
        uplink: Some(1000),
        downlink: Some(2000),
    };
    vec![UsageReport {
        id: UrrId(1),
        sequence: 0,
        trigger: all(UsageReportTrigger::ALL),
        start: Some(NOW),
        end: Some(NOW),
        volume: Some(VolumeMeasurement {
            octets: volume,
            packets: volume,
        }),
        duration: Some(12),
        first_packet: Some(NOW),
        last_packet: Some(NOW),
        information: UsageInformation::BEF,
        query: Some(5),
    }]
}

fn final_usage() -> Vec<FinalUsageReport> {
    let usage = usage().into_iter().map(|usage| FinalUsageReport {
        id: usage.id,
        sequence: usage.sequence,
        trigger: usage.trigger,
        start: usage.start,
        end: usage.end,
        volume: usage.volume,
        duration: usage.duration,
        first_packet: usage.first_packet,
        last_packet: usage.last_packet,
        information: usage.information,
    });
    usage.collect()
}

fn paths() -> PathReport {
    PathReport {
        peers: vec![TunnelPeer {
            addresses: Addresses::Both(V4, V6),
            interface: Some(DestinationInterface::Access),
            network: Some(network()),
        }],
    }
}

fn establishment() -> SessionEstablishmentRequest {
    SessionEstablishmentRequest {
        node: NodeId::Ipv4(V4),
        cp_seid: session(),
        pdrs: create_pdrs(),
        fars: create_fars(),
        urrs: create_urrs(),
        qers: create_qers(),
        bar: Some(create_bar()),
        pdn_type: Some(PdnType::Ipv4v6),
        inactivity_timer: Some(600),
    }
}

fn modification() -> SessionModificationRequest {
    let urr = create_urrs().remove(0);
    let qer = create_qers().remove(0);
    SessionModificationRequest {
        cp_seid: Some(session()),
        remove_pdrs: vec![RemovePdr { id: PdrId(9) }],
        remove_fars: vec![RemoveFar { id: FarId(9) }],
        remove_urrs: vec![RemoveUrr { id: UrrId(9) }],
        remove_qers: vec![RemoveQer { id: QerId(9) }],
        remove_bar: Some(RemoveBar { id: BarId(9) }),
        create_pdrs: create_pdrs(),
        create_fars: create_fars(),
        create_urrs: create_urrs(),
        create_qers: create_qers(),
        create_bar: Some(create_bar()),
        update_pdrs: vec![UpdatePdr {
            id: PdrId(3),
            outer_header_removal: Some(OuterHeaderRemoval::GtpUdpIpv4),
            precedence: Some(1),
            detection: Some(detection(
                LocalTunnel::Given(tunnel()),
                PhoneAddress::Given(Addresses::V6(V6)),
            )),
            far: Some(FarId(1)),
            urrs: vec![UrrId(1)],
            qers: vec![QerId(1)],
            activate: vec![PredefinedRules(b"new".into())],
            deactivate: vec![PredefinedRules(b"old".into())],
        }],
        update_fars: vec![UpdateFar {
            id: FarId(3),
            action: Some(ApplyAction::FORW),
            forwarding: Some(UpdateForwardingParameters {
                destination: Some(DestinationInterface::Access),
                network: Some(network()),
                outer_header: Some(OuterHeaderCreation(tunnel())),
                transport_level_marking: Some(Dscp(46)),
                flags: ModificationFlags::SNDEM,
            }),
            bar: Some(BarId(1)),
        }],
        update_urrs: vec![UpdateUrr {
            id: UrrId(3),
            method: Some(urr.method),
            triggers: Some(urr.triggers),
            period: urr.period,
            volume_threshold: urr.volume_threshold,
            volume_quota: urr.volume_quota,
            time_threshold: urr.time_threshold,
            time_quota: urr.time_quota,
            quota_holding_time: urr.quota_holding_time,
            inactivity_detection_time: urr.inactivity_detection_time,
            information: urr.information,
        }],
        update_qers: vec![UpdateQer {
            id: QerId(3),
            correlation: qer.correlation,
            gate: Some(qer.gate),
            maximum: qer.maximum,
            guaranteed: qer.guaranteed,
            qfi: qer.qfi,
            reflective: qer.reflective,
            paging_policy: qer.paging_policy,
            averaging_window: qer.averaging_window,
        }],
        update_bar: Some(UpdateBar {
            id: BarId(2),
            packets: Some(30),
        }),
        flags: ModificationFlags::DROBU,
        query_urrs: vec![QueryUrr { id: UrrId(1) }],
        inactivity_timer: Some(600),
        query: Some(5),
    }
}

/// Messages about a whole association.
fn node_bodies() -> [Body; 11] {
    [
        HeartbeatRequest { started: NOW }.into(),
        HeartbeatResponse { started: NOW }.into(),
        AssociationSetupRequest {
            node: NodeId::Ipv6(V6),
            started: NOW,
            up_features: all(UpFeatures::ALL),
            cp_features: all(CpFeatures::ALL),
        }
        .into(),
        AssociationSetupResponse {
            node: node(),
            cause: Cause::RequestAccepted,
            started: Some(NOW),
            up_features: UpFeatures::FTUP | UpFeatures::EMPU,
            cp_features: all(CpFeatures::ALL),
        }
        .into(),
        AssociationUpdateRequest {
            node: node(),
            up_features: Some(UpFeatures::default()),
            cp_features: Some(CpFeatures::default()),
            release: ReleaseRequest::SARR | ReleaseRequest::URSS,
            graceful_period: Some(Timer::Minutes(5)),
            flags: AssociationUpdateFlags::PARPS,
        }
        .into(),
        AssociationUpdateResponse {
            node: node(),
            cause: Cause::RequestAccepted,
            up_features: Some(UpFeatures::FTUP),
            cp_features: Some(CpFeatures::LOAD),
        }
        .into(),
        AssociationReleaseRequest { node: node() }.into(),
        AssociationReleaseResponse {
            node: node(),
            cause: Cause::RequestAccepted,
        }
        .into(),
        VersionNotSupportedResponse {}.into(),
        NodeReportRequest {
            node: node(),
            kind: NodeReportType::UPFR | NodeReportType::UPRR,
            failed_paths: Some(paths()),
            recovered_paths: Some(paths()),
        }
        .into(),
        NodeReportResponse {
            node: node(),
            cause: Cause::MandatoryIeIncorrect,
            offending_element: Some(101),
        }
        .into(),
    ]
}

/// Answers about sessions that are created or changed, and a change.
fn session_bodies() -> [Body; 5] {
    [
        SessionEstablishmentResponse {
            node: node(),
            cause: Cause::RequestAccepted,
            offending_element: None,
            up_seid: Some(session()),
            created_pdrs: created_pdrs(),
            failed_rule: None,
            overload: None,
        }
        .into(),
        SessionEstablishmentResponse {
            node: node(),
            cause: Cause::MandatoryIeIncorrect,
            offending_element: Some(44),
            up_seid: None,
            created_pdrs: Vec::new(),
            failed_rule: Some(FailedRuleId::Far(FarId(1))),
            overload: Some(overload()),
        }
        .into(),
        modification().into(),
        SessionModificationResponse {
            cause: Cause::RequestAccepted,
            offending_element: None,
            created_pdrs: created_pdrs(),
            usage: usage(),
            failed_rule: None,
            more_reports: Some(AdditionalReports::Unknown),
            overload: Some(overload()),
        }
        .into(),
        SessionModificationResponse {
            cause: Cause::RuleCreationModificationFailure,
            offending_element: Some(1),
            created_pdrs: Vec::new(),
            usage: Vec::new(),
            failed_rule: Some(FailedRuleId::Pdr(PdrId(1))),
            more_reports: None,
            overload: None,
        }
        .into(),
    ]
}

/// Messages that delete a session or report about it.
fn report_bodies() -> [Body; 6] {
    [
        SessionDeletionRequest {}.into(),
        SessionDeletionResponse {
            cause: Cause::MoreUsageReportToSend,
            offending_element: None,
            usage: final_usage(),
            more_reports: Some(AdditionalReports::Number(2)),
            overload: Some(overload()),
            flags: DeletionResponseFlags::PURU,
        }
        .into(),
        SessionDeletionResponse {
            cause: Cause::ConditionalIeMissing,
            offending_element: Some(1),
            usage: Vec::new(),
            more_reports: None,
            overload: None,
            flags: DeletionResponseFlags::default(),
        }
        .into(),
        SessionReportRequest {
            kind: all(ReportType::ALL),
            downlink_data: Some(DownlinkDataReport {
                pdrs: vec![PdrId(1), PdrId(2)],
                information: vec![DownlinkDataServiceInformation {
                    code_point: Some(46),
                    qfi: Some(qfi()),
                }],
            }),
            usage: usage(),
            error_indication: Some(ErrorIndicationReport {
                tunnels: vec![tunnel()],
            }),
            more_reports: Some(AdditionalReports::Number(1)),
            overload: Some(overload()),
        }
        .into(),
        SessionReportResponse {
            cause: Cause::MandatoryIeMissing,
            offending_element: Some(39),
            update_bar: None,
            flags: ReportResponseFlags::default(),
        }
        .into(),
        SessionReportResponse {
            cause: Cause::RequestAccepted,
            offending_element: None,
            update_bar: Some(UpdateBarInReport {
                id: BarId(1),
                duration: Some(Timer::Infinite),
                packets: Some(3),
            }),
            flags: ReportResponseFlags::DROBU,
        }
        .into(),
    ]
}

fn overload() -> OverloadInformation {
    OverloadInformation {
        sequence: 7,
        reduction: 50,
        validity: Timer::TwoSeconds(5),
        flags: OverloadFlags::AOCI,
    }
}

/// Messages of the control plane protocol.
pub(crate) fn pfcp() -> Vec<rusty_core_codec::pfcp::Message> {
    let mut messages = vec![Message::session(Seid(0), 1, establishment())];
    messages.extend(node_bodies().map(|body| Message::node(0xFF_FFFF, body)));
    messages.extend(session_bodies().map(|body| Message::session(Seid(u64::MAX), 7, body)));
    messages.extend(report_bodies().map(|body| Message::session(Seid(u64::MAX), 7, body)));
    messages[0].header.priority = Some(15);
    messages
}

/// Packets of the tunnels.
pub(crate) fn gtpu() -> Vec<Packet<'static>> {
    // A ping from the phone, which Wireshark dissects too.
    const PING: &[u8] = &[
        0x45, 0, 0, 28, 0, 0, 0, 0, 64, 1, 0xF6, 0xDC, 192, 0, 2, 1, 192, 0, 2, 2, // IPv4
        8, 0, 0xF7, 0xFE, 0, 0, 0, 1, // ICMP
    ];
    let path = |message| Packet {
        teid: Teid(0),
        sequence: Some(1),
        container: None,
        message,
    };
    let tunnel = |sequence, container, message| Packet {
        teid: Teid(0x0102_0304),
        sequence,
        container,
        message,
    };
    let downlink = PduSessionContainer::Downlink(Downlink {
        qfi: qfi(),
        reflective: true,
        paging_policy: Some(paging_policy()),
        sent: Some(1 << 63),
        sequence: Some(0xFF_FFFF),
        multicast_sequence: Some(3),
    });
    let uplink = PduSessionContainer::Uplink(Uplink {
        qfi: qfi(),
        times: Some(Times {
            downlink_sent: 1,
            downlink_received: 2,
            uplink_sent: 3,
        }),
        downlink_delay: Some(4),
        uplink_delay: Some(5),
        sequence: Some(6),
        network_delay: Some(7),
        includes_phone: Some(true),
    });
    let plain = |qfi| PduSessionContainer::Uplink(Uplink::new(qfi));
    vec![
        path(gtpu::Message::EchoRequest),
        path(gtpu::Message::EchoResponse),
        path(gtpu::Message::SupportedExtensionHeaders(&[0x85])),
        path(gtpu::Message::ErrorIndication {
            teid: Teid(9),
            address: IpAddr::V4(V4),
        }),
        path(gtpu::Message::ErrorIndication {
            teid: Teid(9),
            address: IpAddr::V6(V6),
        }),
        tunnel(None, None, gtpu::Message::EndMarker),
        tunnel(
            None,
            Some(PduSessionContainer::Downlink(Downlink::new(qfi()))),
            gtpu::Message::EndMarker,
        ),
        tunnel(None, None, gtpu::Message::Data(PING)),
        tunnel(Some(5), None, gtpu::Message::Data(PING)),
        tunnel(None, Some(plain(qfi())), gtpu::Message::Data(PING)),
        tunnel(None, Some(downlink), gtpu::Message::Data(PING)),
        tunnel(Some(5), Some(uplink), gtpu::Message::Data(PING)),
        tunnel(None, Some(uplink), gtpu::Message::Data(&[])),
    ]
}
