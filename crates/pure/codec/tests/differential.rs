//! Our NGAP octets against those of another implementation, which was generated
//! from the ASN.1 of the specification.
//!
//! `oxirush-ngap` reads and writes with `oxirush-aper`, as our codec does. So this finds a wrong
//! element, order or limit, but not a fault in how numbers, lengths and fragments are encoded.
//! For that there are the messages in `captured.rs` and `scripts/check-wireshark.sh`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::samples;
use oxirush_ngap::{
    Ie, build_ngap, extract_ngap_ies,
    helpers::{global_gnb_id, guami, nr_cgi, plmn, s_nssai, tai},
    ie,
    ngap::*,
};
use proptest::prelude::*;
use rusty_core_codec::ngap as ours;

const AMF_UE_ID: u64 = 0xFF_0000_0001;
const RAN_UE_ID: u32 = 0x8000_0001;
const NAS: [u8; 3] = [0x7E, 0x00, 0x43];

fn slice_rates() -> UESliceMaximumBitRateList {
    let rates = slices()
        .into_iter()
        .map(|s_nssai| UESliceMaximumBitRateItem {
            s_nssai,
            ue_slice_maximum_bit_rate_dl: BitRate(1_000_000_000),
            ue_slice_maximum_bit_rate_ul: BitRate(500_000),
            ie_extensions: None,
        });
    UESliceMaximumBitRateList(rates.collect())
}

fn slices() -> Vec<SNSSAI> {
    vec![s_nssai(1, None), s_nssai(2, Some([0x00, 0xAB, 0xCD]))]
}

fn allowed() -> AllowedNSSAI {
    let items = slices().into_iter().map(|s_nssai| AllowedNSSAIItem {
        s_nssai,
        ie_extensions: None,
    });
    AllowedNSSAI(items.collect())
}

fn support() -> SliceSupportList {
    let items = slices().into_iter().map(|s_nssai| SliceSupportItem {
        s_nssai,
        ie_extensions: None,
    });
    SliceSupportList(items.collect())
}

fn plmns() -> [PLMNIdentity; 2] {
    [plmn("999", "70").unwrap(), plmn("001", "001").unwrap()]
}

fn plmn_support() -> PLMNSupportList {
    let items = plmns().map(|plmn_identity| PLMNSupportItem {
        plmn_identity,
        slice_support_list: support(),
        ie_extensions: None,
    });
    PLMNSupportList(items.into())
}

fn location() -> UserLocationInformation<'static> {
    let [home, other] = plmns();
    UserLocationInformation::userLocationInformationNR(UserLocationInformationNR {
        nr_cgi: nr_cgi(home, 0x12_3456, 24, 0x789).unwrap(),
        tai: tai(other, [1, 2, 3]),
        time_stamp: Some(TimeStamp([4, 5, 6, 7])),
        ie_extensions: None,
    })
}

fn diagnostics() -> CriticalityDiagnostics {
    let item = |ie_criticality, id, type_of_error| CriticalityDiagnosticsIEItem {
        ie_criticality,
        ie_id: ProtocolIEID(id),
        type_of_error,
        ie_extensions: None,
    };
    CriticalityDiagnostics {
        procedure_code: Some(ProcedureCode(21)),
        triggering_message: Some(TriggeringMessage::successful_outcome),
        procedure_criticality: Some(Criticality::Notify),
        ies_criticality_diagnostics: Some(CriticalityDiagnosticsIEList(vec![
            item(Criticality::Reject, 27, TypeOfError::not_understood),
            item(Criticality::Notify, 121, TypeOfError::missing),
        ])),
        ie_extensions: None,
    }
}

fn paged(tai: TAI) -> TAIListForPagingItem {
    TAIListForPagingItem {
        tai,
        ie_extensions: None,
    }
}

fn assistance() -> CoreNetworkAssistanceInformationForInactive {
    let area = TAIListForInactiveItem {
        tai: tai(plmns()[1], [1, 2, 3]),
        ie_extensions: None,
    };
    let bits = |value, length| oxirush_ngap::aper::Bits::new(value, length).unwrap();
    CoreNetworkAssistanceInformationForInactive {
        // The last bits of the identity.
        ue_identity_index_value: UEIdentityIndexValue::indexLength10(bits(0x304, 10)),
        ue_specific_drx: Some(PagingDRX::v64),
        // After six times ten minutes.
        periodic_registration_update_timer: PeriodicRegistrationUpdateTimer(bits(0x06, 8)),
        mico_mode_indication: None,
        tai_list_for_inactive: TAIListForInactive(vec![area]),
        expected_ue_behaviour: None,
        ie_extensions: None,
    }
}

fn s_tmsi() -> FiveGSTMSI {
    let guami = guami(plmns()[0], 0, 0x3FF, 1).unwrap();
    FiveGSTMSI {
        amf_set_id: guami.amf_set_id,
        amf_pointer: guami.amf_pointer,
        five_g_tmsi: FiveGTMSI([1, 2, 3, 4]),
        ie_extensions: None,
    }
}

fn capabilities() -> UESecurityCapabilities<'static> {
    let bits = |first: u8| oxirush_ngap::aper::BitString::from([first, 0]);
    UESecurityCapabilities {
        nr_encryption_algorithms: NRencryptionAlgorithms(bits(0xE0)),
        nr_integrity_protection_algorithms: NRintegrityProtectionAlgorithms(bits(0x60)),
        eutra_encryption_algorithms: EUTRAencryptionAlgorithms(bits(0x80)),
        eutra_integrity_protection_algorithms: EUTRAintegrityProtectionAlgorithms(bits(0x40)),
        ie_extensions: None,
    }
}

fn rates() -> [BitRate; 2] {
    [BitRate(1_000_000_000), BitRate(500_000)]
}

fn tunnel(address: &[u8], teid: [u8; 4]) -> UPTransportLayerInformation<'static> {
    let bits = oxirush_ngap::aper::BitString::from_octets(address.to_vec());
    UPTransportLayerInformation::gTPTunnel(GTPTunnel {
        transport_layer_address: TransportLayerAddress(bits),
        gtp_teid: GTPTEID(teid),
        ie_extensions: None,
    })
}

/// The flows of [`samples::setup_request_transfer`].
fn flow_parameters(dropped: bool) -> [(u64, QosFlowLevelQosParameters); 2] {
    use PreEmptionCapability::{may_trigger_pre_emption, shall_not_trigger_pre_emption};
    use PreEmptionVulnerability::{not_pre_emptable, pre_emptable};
    // Only flow 63 has a guaranteed rate, and the other one ignores it.
    let guaranteed = |is_dropped: bool| GBRQosInformation {
        maximum_flow_bit_rate_dl: BitRate(128_000),
        maximum_flow_bit_rate_ul: BitRate(129_000),
        guaranteed_flow_bit_rate_dl: BitRate(64_000),
        guaranteed_flow_bit_rate_ul: BitRate(65_000),
        notification_control: Some(NotificationControl::notification_requested),
        maximum_packet_loss_rate_dl: is_dropped.then_some(PacketLossRate(1000)),
        maximum_packet_loss_rate_ul: is_dropped.then_some(PacketLossRate(0)),
        ie_extensions: None,
    };
    let parameters = |five_qi, level, capability, vulnerability| QosFlowLevelQosParameters {
        qos_characteristics: QosCharacteristics::nonDynamic5QI(NonDynamic5QIDescriptor {
            five_qi: FiveQI(five_qi),
            priority_level_qos: (five_qi == 254).then_some(PriorityLevelQos(127)),
            averaging_window: dropped.then_some(AveragingWindow(2000)),
            maximum_data_burst_volume: dropped.then_some(MaximumDataBurstVolume(4095)),
            ie_extensions: None,
        }),
        allocation_and_retention_priority: AllocationAndRetentionPriority {
            priority_level_arp: PriorityLevelARP(level),
            pre_emption_capability: capability,
            pre_emption_vulnerability: vulnerability,
            ie_extensions: None,
        },
        gbr_qos_information: (dropped || five_qi == 254).then(|| guaranteed(dropped)),
        reflective_qos_attribute: dropped.then_some(ReflectiveQosAttribute::subject_to),
        additional_qos_flow_information: dropped
            .then_some(AdditionalQosFlowInformation::more_likely),
        ie_extensions: None,
    };
    [
        (
            1,
            parameters(9, 15, shall_not_trigger_pre_emption, pre_emptable),
        ),
        (
            63,
            parameters(254, 1, may_trigger_pre_emption, not_pre_emptable),
        ),
    ]
}

/// That of [`samples::security_policy`].
fn security_indication() -> SecurityIndication {
    let downlink = oxirush_ngap::encode(&MaximumIntegrityProtectedDataRate::bitrate64kbs);
    let extension = ProtocolExtensionField {
        id: ProtocolExtensionID(151),
        criticality: Criticality::Ignore,
        extension_value: downlink.unwrap().into(),
    };
    SecurityIndication {
        integrity_protection_indication: IntegrityProtectionIndication::preferred,
        confidentiality_protection_indication: ConfidentialityProtectionIndication::not_needed,
        maximum_integrity_protected_data_rate_ul: Some(
            MaximumIntegrityProtectedDataRate::maximum_UE_rate,
        ),
        ie_extensions: Some(ProtocolExtensionContainer(vec![extension])),
    }
}

/// That of [`samples::path_switched_transfer`].
fn all_required() -> SecurityIndication {
    SecurityIndication {
        integrity_protection_indication: IntegrityProtectionIndication::required,
        confidentiality_protection_indication: ConfidentialityProtectionIndication::required,
        maximum_integrity_protected_data_rate_ul: Some(
            MaximumIntegrityProtectedDataRate::maximum_UE_rate,
        ),
        ie_extensions: None,
    }
}

/// That of [`samples::PROTECTED`].
const SECURITY_RESULT: SecurityResult = SecurityResult {
    integrity_protection_result: IntegrityProtectionResult::performed,
    confidentiality_protection_result: ConfidentialityProtectionResult::not_performed,
    ie_extensions: None,
};

/// The part of [`samples::setup_request_transfer`], on request with everything set that
/// is dropped.
fn setup_request_transfer(dropped: bool) -> Vec<u8> {
    type Transfer = PDUSessionResourceSetupRequestTransfer<'static>;

    let flows = flow_parameters(dropped).map(|(id, parameters)| QosFlowSetupRequestItem {
        qos_flow_identifier: QosFlowIdentifier(id),
        qos_flow_level_qos_parameters: parameters,
        e_rab_id: dropped.then_some(ERABID(15)),
        ie_extensions: None,
    });
    let [downlink, uplink] = rates();
    let ambr = PDUSessionAggregateMaximumBitRate {
        pdu_session_aggregate_maximum_bit_rate_dl: downlink,
        pdu_session_aggregate_maximum_bit_rate_ul: uplink,
        ie_extensions: None,
    };
    let v4 = [192, 0, 2, 1];
    let v6 = [0x20, 1, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    let flows = QosFlowSetupRequestList(flows.into());
    let elements = [
        ie::PDUSessionAggregateMaximumBitRate::field_of::<Transfer>(ambr),
        ie::UL_NGU_UP_TNLInformation::field_of::<Transfer>(tunnel(
            &[&v4[..], &v6].concat(),
            [1, 2, 3, 4],
        )),
        ie::PDUSessionType::field_of::<Transfer>(PDUSessionType::ipv4v6),
        ie::SecurityIndication::field_of::<Transfer>(security_indication()),
        ie::QosFlowSetupRequestList::field_of::<Transfer>(flows),
    ];
    let transfer = PDUSessionResourceSetupRequestTransfer {
        protocol_ies: ProtocolIEContainer(elements.map(Result::unwrap).into()),
    };
    let octets = oxirush_ngap::encode(&transfer).unwrap();
    let deviations = Transfer::check(&octets).unwrap();
    assert!(deviations.is_empty(), "{deviations:?}");
    octets
}

fn setup_response_transfer(dropped: bool) -> Vec<u8> {
    let used = |id| AssociatedQosFlowItem {
        qos_flow_identifier: QosFlowIdentifier(id),
        qos_flow_mapping_indication: dropped
            .then_some(AssociatedQosFlowItemQosFlowMappingIndication::dl),
        ie_extensions: None,
    };
    let failed = QosFlowWithCauseItem {
        qos_flow_identifier: QosFlowIdentifier(63),
        cause: Cause::radioNetwork(CauseRadioNetwork::not_supported_5QI_value),
        ie_extensions: None,
    };
    oxirush_ngap::encode(&PDUSessionResourceSetupResponseTransfer {
        dl_qos_flow_per_tnl_information: QosFlowPerTNLInformation {
            up_transport_layer_information: tunnel(&[192, 0, 2, 2], [0xFF; 4]),
            associated_qos_flow_list: AssociatedQosFlowList(vec![used(1), used(2)]),
            ie_extensions: None,
        },
        additional_dl_qos_flow_per_tnl_information: None,
        security_result: Some(SECURITY_RESULT),
        qos_flow_failed_to_setup_list: Some(QosFlowListWithCause(vec![failed])),
        ie_extensions: None,
    })
    .unwrap()
}

/// The part of [`samples::modify_request_transfer`], on request with everything set that is
/// dropped.
fn modify_request_transfer(dropped: bool) -> Vec<u8> {
    type Transfer = PDUSessionResourceModifyRequestTransfer<'static>;

    let flows = flow_parameters(dropped).map(|(id, parameters)| QosFlowAddOrModifyRequestItem {
        qos_flow_identifier: QosFlowIdentifier(id),
        qos_flow_level_qos_parameters: Some(parameters),
        e_rab_id: dropped.then_some(ERABID(15)),
        ie_extensions: None,
    });
    let [downlink, uplink] = rates();
    let ambr = PDUSessionAggregateMaximumBitRate {
        pdu_session_aggregate_maximum_bit_rate_dl: downlink,
        pdu_session_aggregate_maximum_bit_rate_ul: uplink,
        ie_extensions: None,
    };
    let released = QosFlowWithCauseItem {
        qos_flow_identifier: QosFlowIdentifier(3),
        cause: Cause::radioNetwork(CauseRadioNetwork::unspecified),
        ie_extensions: None,
    };
    let elements = [
        ie::PDUSessionAggregateMaximumBitRate::field_of::<Transfer>(ambr),
        ie::QosFlowAddOrModifyRequestList::field_of::<Transfer>(QosFlowAddOrModifyRequestList(
            flows.into(),
        )),
        ie::QosFlowToReleaseList::field_of::<Transfer>(QosFlowListWithCause(vec![released])),
    ];
    let transfer = PDUSessionResourceModifyRequestTransfer {
        protocol_ies: ProtocolIEContainer(elements.map(Result::unwrap).into()),
    };
    oxirush_ngap::encode(&transfer).unwrap()
}

fn modify_response_transfer() -> Vec<u8> {
    let modified = |id| QosFlowAddOrModifyResponseItem {
        qos_flow_identifier: QosFlowIdentifier(id),
        ie_extensions: None,
    };
    let failed = QosFlowWithCauseItem {
        qos_flow_identifier: QosFlowIdentifier(63),
        cause: Cause::radioNetwork(CauseRadioNetwork::not_supported_5QI_value),
        ie_extensions: None,
    };
    oxirush_ngap::encode(&PDUSessionResourceModifyResponseTransfer {
        dl_ngu_up_tnl_information: None,
        ul_ngu_up_tnl_information: None,
        qos_flow_add_or_modify_response_list: Some(QosFlowAddOrModifyResponseList(vec![
            modified(1),
            modified(2),
        ])),
        additional_dl_qos_flow_per_tnl_information: None,
        qos_flow_failed_to_add_or_modify_list: Some(QosFlowListWithCause(vec![failed])),
        ie_extensions: None,
    })
    .unwrap()
}

fn notify_transfer() -> Vec<u8> {
    let notified = |id, notification_cause| QosFlowNotifyItem {
        qos_flow_identifier: QosFlowIdentifier(id),
        notification_cause,
        ie_extensions: None,
    };
    let released = QosFlowWithCauseItem {
        qos_flow_identifier: QosFlowIdentifier(63),
        cause: Cause::radioNetwork(CauseRadioNetwork::not_supported_5QI_value),
        ie_extensions: None,
    };
    oxirush_ngap::encode(&PDUSessionResourceNotifyTransfer {
        qos_flow_notify_list: Some(QosFlowNotifyList(vec![
            notified(1, NotificationCause::not_fulfilled),
            notified(2, NotificationCause::fulfilled),
        ])),
        qos_flow_released_list: Some(QosFlowListWithCause(vec![released])),
        ie_extensions: None,
    })
    .unwrap()
}

fn setup_failure_transfer() -> Vec<u8> {
    oxirush_ngap::encode(&PDUSessionResourceSetupUnsuccessfulTransfer {
        cause: Cause::transport(CauseTransport::transport_resource_unavailable),
        criticality_diagnostics: Some(diagnostics()),
        ie_extensions: None,
    })
    .unwrap()
}

fn release_command_transfer() -> Vec<u8> {
    oxirush_ngap::encode(&PDUSessionResourceReleaseCommandTransfer {
        cause: Cause::nas(CauseNas::normal_release),
        ie_extensions: None,
    })
    .unwrap()
}

fn release_response_transfer() -> Vec<u8> {
    let nothing = PDUSessionResourceReleaseResponseTransfer {
        ie_extensions: None,
    };
    oxirush_ngap::encode(&nothing).unwrap()
}

fn to_set_up(
    session: u8,
    nas: Option<Vec<u8>>,
    s_nssai: SNSSAI,
) -> PDUSessionResourceSetupItemSUReq<'static> {
    PDUSessionResourceSetupItemSUReq {
        pdu_session_id: PDUSessionID(session),
        pdu_session_nas_pdu: nas.map(|nas| NASPDU(nas.into())),
        s_nssai,
        pdu_session_resource_setup_request_transfer: setup_request_transfer(false).into(),
        ie_extensions: None,
    }
}

fn to_modify(session: u8, nas: Option<Vec<u8>>) -> PDUSessionResourceModifyItemModReq<'static> {
    PDUSessionResourceModifyItemModReq {
        pdu_session_id: PDUSessionID(session),
        nas_pdu: nas.map(|nas| NASPDU(nas.into())),
        pdu_session_resource_modify_request_transfer: modify_request_transfer(false).into(),
        ie_extensions: None,
    }
}

fn connection(amf: Option<u64>, ran: Option<u32>) -> UEAssociatedLogicalNGConnectionItem {
    UEAssociatedLogicalNGConnectionItem {
        amf_ue_ngap_id: amf.map(AMFUENGAPID),
        ran_ue_ngap_id: ran.map(RANUENGAPID),
        ie_extensions: None,
    }
}

fn connections() -> UEAssociatedLogicalNGConnectionList {
    UEAssociatedLogicalNGConnectionList(vec![
        connection(Some(AMF_UE_ID), Some(RAN_UE_ID)),
        connection(Some(AMF_UE_ID), None),
        connection(None, Some(RAN_UE_ID)),
    ])
}

fn moved_cell() -> NGRANCGI {
    NGRANCGI::nR_CGI(nr_cgi(plmns()[0], 0x12_3456, 24, 0x789).unwrap())
}

fn encoded<T: oxirush_ngap::aper::Encode>(value: &T) -> Vec<u8> {
    oxirush_ngap::encode(value).unwrap()
}

/// The part of [`samples::handover_accepted_transfer`].
fn handover_accepted_transfer() -> Vec<u8> {
    let flow = |id, forwarded: bool| QosFlowItemWithDataForwarding {
        qos_flow_identifier: QosFlowIdentifier(id),
        data_forwarding_accepted: forwarded
            .then_some(DataForwardingAccepted::data_forwarding_accepted),
        ie_extensions: None,
    };
    let failed = QosFlowWithCauseItem {
        qos_flow_identifier: QosFlowIdentifier(63),
        cause: Cause::radioNetwork(CauseRadioNetwork::not_supported_5QI_value),
        ie_extensions: None,
    };
    encoded(&HandoverRequestAcknowledgeTransfer {
        dl_ngu_up_tnl_information: tunnel(&[192, 0, 2, 2], [0xFF; 4]),
        dl_forwarding_up_tnl_information: Some(both_addresses()),
        security_result: Some(SECURITY_RESULT),
        qos_flow_setup_response_list: QosFlowListWithDataForwarding(vec![
            flow(1, true),
            flow(2, false),
        ]),
        qos_flow_failed_to_setup_list: Some(QosFlowListWithCause(vec![failed])),
        data_forwarding_response_drb_list: Some(bearer_forwarding()),
        ie_extensions: None,
    })
}

fn both_addresses() -> UPTransportLayerInformation<'static> {
    let v4 = [192, 0, 2, 1];
    let v6 = [0x20, 1, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    tunnel(&[&v4[..], &v6].concat(), [1, 2, 3, 4])
}

fn bearer_forwarding() -> DataForwardingResponseDRBList<'static> {
    let there = || Some(tunnel(&[192, 0, 2, 2], [0xFF; 4]));
    let bearer = |id, downlink, uplink| DataForwardingResponseDRBItem {
        drb_id: DRBID(id),
        dl_forwarding_up_tnl_information: downlink,
        ul_forwarding_up_tnl_information: uplink,
        ie_extensions: None,
    };
    DataForwardingResponseDRBList(vec![
        bearer(1, there(), Some(both_addresses())),
        bearer(2, there(), None),
        bearer(32, None, there()),
    ])
}

fn handover_command_transfer() -> Vec<u8> {
    let flow = |id| QosFlowToBeForwardedItem {
        qos_flow_identifier: QosFlowIdentifier(id),
        ie_extensions: None,
    };
    encoded(&HandoverCommandTransfer {
        dl_forwarding_up_tnl_information: Some(both_addresses()),
        qos_flow_to_be_forwarded_list: Some(QosFlowToBeForwardedList(vec![flow(1), flow(63)])),
        data_forwarding_response_drb_list: Some(bearer_forwarding()),
        ie_extensions: None,
    })
}

/// The part of [`samples::source_container`], on request with everything set that is dropped.
fn source_container(dropped: bool) -> Vec<u8> {
    let flow = |id, forwarded: bool| QosFlowInformationItem {
        qos_flow_identifier: QosFlowIdentifier(id),
        dl_forwarding: forwarded.then_some(DLForwarding::dl_forwarding_proposed),
        ie_extensions: None,
    };
    let carried = |id, direction: Option<AssociatedQosFlowItemQosFlowMappingIndication>| {
        AssociatedQosFlowItem {
            qos_flow_identifier: QosFlowIdentifier(id),
            qos_flow_mapping_indication: direction.filter(|_| dropped),
            ie_extensions: None,
        }
    };
    let bearer = |id, flows| DRBsToQosFlowsMappingItem {
        drb_id: DRBID(id),
        associated_qos_flow_list: AssociatedQosFlowList(flows),
        ie_extensions: None,
    };
    let bearers = DRBsToQosFlowsMappingList(vec![
        bearer(
            1,
            vec![
                carried(1, Some(AssociatedQosFlowItemQosFlowMappingIndication::ul)),
                carried(2, None),
            ],
        ),
        bearer(
            32,
            vec![carried(
                2,
                Some(AssociatedQosFlowItemQosFlowMappingIndication::dl),
            )],
        ),
    ]);
    let from_4g = |id, dl_forwarding| ERABInformationItem {
        e_rab_id: ERABID(id),
        dl_forwarding,
        ie_extensions: None,
    };
    let from_4g = ERABInformationList(vec![
        from_4g(0, None),
        from_4g(15, Some(DLForwarding::dl_forwarding_proposed)),
    ]);
    let session = |id, flows, bearers| PDUSessionResourceInformationItem {
        pdu_session_id: PDUSessionID(id),
        qos_flow_information_list: QosFlowInformationList(flows),
        drbs_to_qos_flows_mapping_list: bearers,
        ie_extensions: None,
    };
    let visited = |cell_size, seconds| LastVisitedCellItem {
        last_visited_cell_information: LastVisitedCellInformation::nGRANCell(
            LastVisitedNGRANCellInformation {
                global_cell_id: moved_cell(),
                cell_type: CellType {
                    cell_size,
                    ie_extensions: None,
                },
                time_ue_stayed_in_cell: TimeUEStayedInCell(seconds),
                time_ue_stayed_in_cell_enhanced_granularity: dropped
                    .then_some(TimeUEStayedInCellEnhancedGranularity(40_950)),
                ho_cause_value: dropped.then_some(Cause::misc(CauseMisc::om_intervention)),
                ie_extensions: None,
            },
        ),
        ie_extensions: None,
    };
    encoded(&SourceNGRANNodeToTargetNGRANNodeTransparentContainer {
        rrc_container: RRCContainer(vec![0x10, 0, 0x10, 0].into()),
        pdu_session_resource_information_list: Some(PDUSessionResourceInformationList(vec![
            session(5, vec![flow(1, true), flow(2, false)], Some(bearers)),
            session(15, vec![flow(63, false)], None),
        ])),
        e_rab_information_list: dropped.then_some(from_4g),
        target_cell_id: moved_cell(),
        index_to_rfsp: dropped.then_some(IndexToRFSP(256)),
        ue_history_information: UEHistoryInformation(vec![
            visited(CellSize::large, 4095),
            visited(CellSize::verysmall, 0),
        ]),
        ie_extensions: None,
    })
}

fn target_container() -> Vec<u8> {
    encoded(&TargetNGRANNodeToSourceNGRANNodeTransparentContainer {
        rrc_container: RRCContainer(vec![0, 144, 25, 0, 80, 64, 128, 36, 105, 64, 192].into()),
        ie_extensions: None,
    })
}

/// Two bearers, one with short numbers and packets that are missing, and one with long numbers.
fn bearer_status() -> RANStatusTransferTransparentContainer<'static> {
    let short = |number, overflows| COUNTValueForPDCPSN12 {
        pdcp_sn12: number,
        hfn_pdcp_sn12: overflows,
        ie_extensions: None,
    };
    let long = |number, overflows| COUNTValueForPDCPSN18 {
        pdcp_sn18: number,
        hfn_pdcp_sn18: overflows,
        ie_extensions: None,
    };
    let missing = oxirush_ngap::aper::BitString::from([0b1010_0000, 0b0000_0001]);
    RANStatusTransferTransparentContainer {
        drbs_subject_to_status_transfer_list: DRBsSubjectToStatusTransferList(vec![
            DRBsSubjectToStatusTransferItem {
                drb_id: DRBID(1),
                drb_status_ul: DRBStatusUL::dRBStatusUL12(DRBStatusUL12 {
                    ul_count_value: short(4095, 1),
                    receive_status_of_ul_pdcp_sdus: Some(missing),
                    ie_extension: None,
                }),
                drb_status_dl: DRBStatusDL::dRBStatusDL12(DRBStatusDL12 {
                    dl_count_value: short(7, 0),
                    ie_extension: None,
                }),
                ie_extension: None,
            },
            DRBsSubjectToStatusTransferItem {
                drb_id: DRBID(32),
                drb_status_ul: DRBStatusUL::dRBStatusUL18(DRBStatusUL18 {
                    ul_count_value: long(262_143, 16_383),
                    receive_status_of_ul_pdcp_sdus: None,
                    ie_extension: None,
                }),
                drb_status_dl: DRBStatusDL::dRBStatusDL18(DRBStatusDL18 {
                    dl_count_value: long(0, 1),
                    ie_extension: None,
                }),
                ie_extension: None,
            },
        ]),
        ie_extensions: None,
    }
}

/// The messages about a handover, for [`theirs`].
#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
fn handover() -> Vec<NGAPPDU<'static>> {
    let [home, other] = plmns();
    let [downlink, uplink] = rates();
    let [_, second] = slices().try_into().unwrap();
    let unspecified = || Cause::radioNetwork(CauseRadioNetwork::unspecified);
    let desirable = || Cause::radioNetwork(CauseRadioNetwork::handover_desirable_for_radio_reason);
    let messages = [
        build_ngap!(
            HandoverRequired,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            HandoverType(HandoverType::intra5gs),
            Cause(desirable()),
            TargetID(TargetID::targetRANNodeID(TargetRANNodeID {
                global_ran_node_id: GlobalRANNodeID::globalGNB_ID(
                    global_gnb_id(home, 0x2A_BCDE, 22).unwrap()
                ),
                selected_tai: tai(other, [1, 2, 3]),
                ie_extensions: None,
            })),
            DirectForwardingPathAvailability(
                DirectForwardingPathAvailability::direct_path_available
            ),
            PDUSessionResourceListHORqd(PDUSessionResourceListHORqd(vec![
                PDUSessionResourceItemHORqd {
                    pdu_session_id: PDUSessionID(5),
                    handover_required_transfer: encoded(&HandoverRequiredTransfer {
                        direct_forwarding_path_availability: Some(
                            DirectForwardingPathAvailability::direct_path_available
                        ),
                        ie_extensions: None,
                    })
                    .into(),
                    ie_extensions: None,
                }
            ])),
            SourceToTarget_TransparentContainer(source_container(false)),
        ),
        build_ngap!(
            HandoverCommand,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            HandoverType(HandoverType::intra5gs),
            PDUSessionResourceHandoverList(PDUSessionResourceHandoverList(vec![
                PDUSessionResourceHandoverItem {
                    pdu_session_id: PDUSessionID(5),
                    handover_command_transfer: handover_command_transfer().into(),
                    ie_extensions: None,
                }
            ])),
            PDUSessionResourceToReleaseListHOCmd(PDUSessionResourceToReleaseListHOCmd(vec![
                PDUSessionResourceToReleaseItemHOCmd {
                    pdu_session_id: PDUSessionID(15),
                    handover_preparation_unsuccessful_transfer: encoded(
                        &HandoverPreparationUnsuccessfulTransfer {
                            cause: unspecified(),
                            ie_extensions: None,
                        }
                    )
                    .into(),
                    ie_extensions: None,
                }
            ])),
            TargetToSource_TransparentContainer(target_container()),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            HandoverPreparationFailure,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            Cause(unspecified()),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            HandoverRequest,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            HandoverType(HandoverType::intra5gs),
            Cause(desirable()),
            UEAggregateMaximumBitRate(UEAggregateMaximumBitRate {
                ue_aggregate_maximum_bit_rate_dl: downlink,
                ue_aggregate_maximum_bit_rate_ul: uplink,
                ie_extensions: None,
            }),
            CoreNetworkAssistanceInformationForInactive(assistance()),
            UESecurityCapabilities(capabilities()),
            SecurityContext(SecurityContext {
                next_hop_chaining_count: NextHopChainingCount(5),
                next_hop_nh: SecurityKey(oxirush_ngap::aper::BitString::from_octets(
                    samples::KEY.to_vec()
                )),
                ie_extensions: None,
            }),
            NewSecurityContextInd(NewSecurityContextInd::R_true),
            NASC(NASPDU(vec![1, 2, 3, 4, 5, 6, 7].into())),
            PDUSessionResourceSetupListHOReq(PDUSessionResourceSetupListHOReq(vec![
                PDUSessionResourceSetupItemHOReq {
                    pdu_session_id: PDUSessionID(5),
                    s_nssai: second,
                    handover_request_transfer: setup_request_transfer(false).into(),
                    ie_extensions: None,
                }
            ])),
            AllowedNSSAI(allowed()),
            SourceToTarget_TransparentContainer(source_container(false)),
            RRCInactiveTransitionReportRequest(
                RRCInactiveTransitionReportRequest::single_rrc_connected_state_report
            ),
            GUAMI(guami(home, 1, 1, 1).unwrap()),
            UESliceMaximumBitRateList(slice_rates()),
        ),
        build_ngap!(
            HandoverRequestAcknowledge,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            PDUSessionResourceAdmittedList(PDUSessionResourceAdmittedList(vec![
                PDUSessionResourceAdmittedItem {
                    pdu_session_id: PDUSessionID(5),
                    handover_request_acknowledge_transfer: handover_accepted_transfer().into(),
                    ie_extensions: None,
                }
            ])),
            PDUSessionResourceFailedToSetupListHOAck(PDUSessionResourceFailedToSetupListHOAck(
                vec![PDUSessionResourceFailedToSetupItemHOAck {
                    pdu_session_id: PDUSessionID(15),
                    handover_resource_allocation_unsuccessful_transfer: encoded(
                        &HandoverResourceAllocationUnsuccessfulTransfer {
                            cause: Cause::transport(CauseTransport::transport_resource_unavailable),
                            criticality_diagnostics: Some(diagnostics()),
                            ie_extensions: None,
                        }
                    )
                    .into(),
                    ie_extensions: None,
                }]
            )),
            TargetToSource_TransparentContainer(target_container()),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            HandoverFailure,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            Cause(unspecified()),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            HandoverNotify,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            UserLocationInformation(location()),
        ),
        build_ngap!(
            UplinkRANStatusTransfer,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            RANStatusTransfer_TransparentContainer(bearer_status()),
        ),
        build_ngap!(
            DownlinkRANStatusTransfer,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            RANStatusTransfer_TransparentContainer(bearer_status()),
        ),
        build_ngap!(
            HandoverCancel,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            Cause(unspecified()),
        ),
        build_ngap!(
            HandoverCancelAcknowledge,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            CriticalityDiagnostics(diagnostics()),
        ),
    ];
    messages.map(Result::unwrap).into()
}

fn modify_indication() -> Vec<u8> {
    let flow = |id| AssociatedQosFlowItem {
        qos_flow_identifier: QosFlowIdentifier(id),
        qos_flow_mapping_indication: None,
        ie_extensions: None,
    };
    encoded(&PDUSessionResourceModifyIndicationTransfer {
        dl_qos_flow_per_tnl_information: QosFlowPerTNLInformation {
            up_transport_layer_information: tunnel(&[192, 0, 2, 2], [0xFF; 4]),
            associated_qos_flow_list: AssociatedQosFlowList(vec![flow(1), flow(63)]),
            ie_extensions: None,
        },
        additional_dl_qos_flow_per_tnl_information: None,
        ie_extensions: None,
    })
}

fn modify_confirm() -> Vec<u8> {
    let flow = |id| QosFlowModifyConfirmItem {
        qos_flow_identifier: QosFlowIdentifier(id),
        ie_extensions: None,
    };
    let failed = QosFlowWithCauseItem {
        qos_flow_identifier: QosFlowIdentifier(63),
        cause: Cause::radioNetwork(CauseRadioNetwork::not_supported_5QI_value),
        ie_extensions: None,
    };
    encoded(&PDUSessionResourceModifyConfirmTransfer {
        qos_flow_modify_confirm_list: QosFlowModifyConfirmList(vec![flow(1), flow(63)]),
        ul_ngu_up_tnl_information: both_addresses(),
        additional_ng_u_up_tnl_information: None,
        qos_flow_failed_to_modify_list: Some(QosFlowListWithCause(vec![failed])),
        ie_extensions: None,
    })
}

fn not_modified() -> Vec<u8> {
    encoded(&PDUSessionResourceModifyIndicationUnsuccessfulTransfer {
        cause: Cause::radioNetwork(CauseRadioNetwork::unspecified),
        ie_extensions: None,
    })
}

/// The messages about a tunnel to a second gNB, for [`theirs`].
fn moved_tunnel() -> Vec<NGAPPDU<'static>> {
    let messages = [
        build_ngap!(
            PDUSessionResourceModifyIndication,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            PDUSessionResourceModifyListModInd(PDUSessionResourceModifyListModInd(vec![
                PDUSessionResourceModifyItemModInd {
                    pdu_session_id: PDUSessionID(5),
                    pdu_session_resource_modify_indication_transfer: modify_indication().into(),
                    ie_extensions: None,
                }
            ])),
            UserLocationInformation(location()),
        ),
        build_ngap!(
            PDUSessionResourceModifyConfirm,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            PDUSessionResourceModifyListModCfm(PDUSessionResourceModifyListModCfm(vec![
                PDUSessionResourceModifyItemModCfm {
                    pdu_session_id: PDUSessionID(5),
                    pdu_session_resource_modify_confirm_transfer: modify_confirm().into(),
                    ie_extensions: None,
                }
            ])),
            PDUSessionResourceFailedToModifyListModCfm(PDUSessionResourceFailedToModifyListModCfm(
                vec![PDUSessionResourceFailedToModifyItemModCfm {
                    pdu_session_id: PDUSessionID(15),
                    pdu_session_resource_modify_indication_unsuccessful_transfer: not_modified()
                        .into(),
                    ie_extensions: None,
                }]
            )),
            CriticalityDiagnostics(diagnostics()),
        ),
    ];
    messages.map(Result::unwrap).into()
}

/// The messages about a path switch, for [`theirs`].
fn security_information() -> UserPlaneSecurityInformation {
    UserPlaneSecurityInformation {
        security_result: SECURITY_RESULT,
        security_indication: security_indication(),
        ie_extensions: None,
    }
}

#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
fn path_switch() -> Vec<NGAPPDU<'static>> {
    let not_switched = || {
        encoded(&PathSwitchRequestSetupFailedTransfer {
            cause: Cause::radioNetwork(CauseRadioNetwork::unspecified),
            ie_extensions: None,
        })
    };
    let refused = || {
        encoded(&PathSwitchRequestUnsuccessfulTransfer {
            cause: Cause::radioNetwork(CauseRadioNetwork::unspecified),
            ie_extensions: None,
        })
    };
    let accepted = |id| QosFlowAcceptedItem {
        qos_flow_identifier: QosFlowIdentifier(id),
        ie_extensions: None,
    };
    let messages = [
        build_ngap!(
            PathSwitchRequest,
            RAN_UE_NGAP_ID(RAN_UE_ID),
            SourceAMF_UE_NGAP_ID(AMF_UE_ID),
            UserLocationInformation(location()),
            UESecurityCapabilities(capabilities()),
            PDUSessionResourceToBeSwitchedDLList(PDUSessionResourceToBeSwitchedDLList(vec![
                PDUSessionResourceToBeSwitchedDLItem {
                    pdu_session_id: PDUSessionID(5),
                    path_switch_request_transfer: encoded(&PathSwitchRequestTransfer {
                        dl_ngu_up_tnl_information: tunnel(&[192, 0, 2, 2], [0xFF; 4]),
                        dl_ngu_tnl_information_reused: None,
                        user_plane_security_information: Some(security_information()),
                        qos_flow_accepted_list: QosFlowAcceptedList(vec![
                            accepted(1),
                            accepted(63),
                        ]),
                        ie_extensions: None,
                    })
                    .into(),
                    ie_extensions: None,
                }
            ])),
            PDUSessionResourceFailedToSetupListPSReq(PDUSessionResourceFailedToSetupListPSReq(
                vec![PDUSessionResourceFailedToSetupItemPSReq {
                    pdu_session_id: PDUSessionID(15),
                    path_switch_request_setup_failed_transfer: not_switched().into(),
                    ie_extensions: None,
                }]
            )),
        ),
        build_ngap!(
            PathSwitchRequestAcknowledge,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            UESecurityCapabilities(capabilities()),
            SecurityContext(SecurityContext {
                next_hop_chaining_count: NextHopChainingCount(5),
                next_hop_nh: SecurityKey(oxirush_ngap::aper::BitString::from_octets(
                    samples::KEY.to_vec()
                )),
                ie_extensions: None,
            }),
            NewSecurityContextInd(NewSecurityContextInd::R_true),
            PDUSessionResourceSwitchedList(PDUSessionResourceSwitchedList(vec![
                PDUSessionResourceSwitchedItem {
                    pdu_session_id: PDUSessionID(5),
                    path_switch_request_acknowledge_transfer: encoded(
                        &PathSwitchRequestAcknowledgeTransfer {
                            ul_ngu_up_tnl_information: Some(both_addresses()),
                            security_indication: Some(all_required()),
                            ie_extensions: None,
                        }
                    )
                    .into(),
                    ie_extensions: None,
                }
            ])),
            PDUSessionResourceReleasedListPSAck(PDUSessionResourceReleasedListPSAck(vec![
                PDUSessionResourceReleasedItemPSAck {
                    pdu_session_id: PDUSessionID(15),
                    path_switch_request_unsuccessful_transfer: refused().into(),
                    ie_extensions: None,
                }
            ])),
            AllowedNSSAI(allowed()),
            CoreNetworkAssistanceInformationForInactive(assistance()),
            RRCInactiveTransitionReportRequest(
                RRCInactiveTransitionReportRequest::subsequent_state_transition_report
            ),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            PathSwitchRequestFailure,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            PDUSessionResourceReleasedListPSFail(PDUSessionResourceReleasedListPSFail(vec![
                PDUSessionResourceReleasedItemPSFail {
                    pdu_session_id: PDUSessionID(15),
                    path_switch_request_unsuccessful_transfer: refused().into(),
                    ie_extensions: None,
                }
            ])),
            CriticalityDiagnostics(diagnostics()),
        ),
    ];
    messages.map(Result::unwrap).into()
}

/// The messages of [`samples::ngap`], built by hand with the other implementation.
/// It sets the criticalities on its own.
#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
fn theirs() -> Vec<NGAPPDU<'static>> {
    let [home, other] = plmns();
    let area = SupportedTAItem {
        tac: TAC([1, 2, 3]),
        broadcast_plmn_list: BroadcastPLMNList(
            plmns()
                .map(|plmn_identity| BroadcastPLMNItem {
                    plmn_identity,
                    tai_slice_support_list: support(),
                    ie_extensions: None,
                })
                .into(),
        ),
        ie_extensions: None,
    };
    let served = |guami, backup: Option<&'static str>| ServedGUAMIItem {
        guami,
        backup_amf_name: backup.map(|name| AMFName(name.into())),
        ie_extensions: None,
    };
    let [downlink, uplink] = rates();
    let [first, second] = slices().try_into().unwrap();
    let messages = [
        build_ngap!(
            NGSetupRequest,
            GlobalRANNodeID(GlobalRANNodeID::globalGNB_ID(
                global_gnb_id(home, 0x2A_BCDE, 22).unwrap()
            )),
            RANNodeName("gNB (1)"),
            SupportedTAList(SupportedTAList(vec![area])),
            DefaultPagingDRX(PagingDRX::v128),
        ),
        build_ngap!(
            NGSetupResponse,
            AMFName("amf.example"),
            ServedGUAMIList(ServedGUAMIList(vec![
                served(guami(home, 1, 1, 1).unwrap(), Some("spare")),
                served(guami(other, 0xFF, 0x1FF, 0).unwrap(), None),
            ])),
            RelativeAMFCapacity(RelativeAMFCapacity(254)),
            PLMNSupportList(plmn_support()),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            NGSetupFailure,
            Cause(Cause::misc(CauseMisc::unknown_PLMN_or_SNPN)),
            TimeToWait(TimeToWait::v20s),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            InitialUEMessage,
            RAN_UE_NGAP_ID(RAN_UE_ID),
            NAS_PDU(NAS.to_vec()),
            UserLocationInformation(location()),
            RRCEstablishmentCause(RRCEstablishmentCause::notAvailable),
            FiveG_S_TMSI(s_tmsi()),
            UEContextRequest(UEContextRequest::requested),
            AllowedNSSAI(allowed()),
        ),
        build_ngap!(
            DownlinkNASTransport,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            NAS_PDU(NAS.to_vec()),
            AllowedNSSAI(allowed()),
        ),
        build_ngap!(
            UplinkNASTransport,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            NAS_PDU(NAS.to_vec()),
            UserLocationInformation(location()),
        ),
        build_ngap!(
            OverloadStart,
            AMFOverloadResponse(OverloadResponse::overloadAction(
                OverloadAction::reject_rrc_cr_signalling
            )),
            AMFTrafficLoadReductionIndication(TrafficLoadReductionIndication(75)),
        ),
        build_ngap!(OverloadStop),
        build_ngap!(
            NASNonDeliveryIndication,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            NAS_PDU(NAS.to_vec()),
            Cause(Cause::radioNetwork(
                CauseRadioNetwork::xn_handover_triggered
            )),
        ),
        build_ngap!(
            InitialContextSetupRequest,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            CoreNetworkAssistanceInformationForInactive(assistance()),
            GUAMI(guami(home, 1, 1, 1).unwrap()),
            AllowedNSSAI(allowed()),
            UESecurityCapabilities(capabilities()),
            SecurityKey(samples::KEY),
            NAS_PDU(NAS.to_vec()),
            RRCInactiveTransitionReportRequest(
                RRCInactiveTransitionReportRequest::subsequent_state_transition_report
            ),
            UESliceMaximumBitRateList(slice_rates()),
        ),
        build_ngap!(
            InitialContextSetupResponse,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            InitialContextSetupFailure,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            Cause(Cause::radioNetwork(
                CauseRadioNetwork::radio_resources_not_available
            )),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            UEContextModificationRequest,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            UEAggregateMaximumBitRate(UEAggregateMaximumBitRate {
                ue_aggregate_maximum_bit_rate_dl: downlink,
                ue_aggregate_maximum_bit_rate_ul: uplink,
                ie_extensions: None,
            }),
            CoreNetworkAssistanceInformationForInactive(assistance()),
            RRCInactiveTransitionReportRequest(RRCInactiveTransitionReportRequest::cancel_report),
        ),
        build_ngap!(
            UEContextModificationResponse,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            RRCState(RRCState::connected),
            UserLocationInformation(location()),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            UEContextModificationFailure,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            Cause(Cause::radioNetwork(
                CauseRadioNetwork::radio_resources_not_available
            )),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            RRCInactiveTransitionReport,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            RRCState(RRCState::inactive),
            UserLocationInformation(location()),
        ),
        build_ngap!(
            UEContextReleaseRequest,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            PDUSessionResourceListCxtRelReq(PDUSessionResourceListCxtRelReq(
                [5, 15]
                    .map(|id| PDUSessionResourceItemCxtRelReq {
                        pdu_session_id: PDUSessionID(id),
                        ie_extensions: None,
                    })
                    .into()
            )),
            Cause(Cause::radioNetwork(
                CauseRadioNetwork::radio_connection_with_ue_lost
            )),
        ),
        build_ngap!(
            UEContextReleaseCommand,
            UE_NGAP_IDs(UENGAPIDs::uE_NGAP_ID_pair(UENGAPIDPair {
                amf_ue_ngap_id: AMFUENGAPID(AMF_UE_ID),
                ran_ue_ngap_id: RANUENGAPID(RAN_UE_ID),
                ie_extensions: None,
            })),
            Cause(Cause::nas(CauseNas::uE_not_in_PLMN_serving_area)),
        ),
        build_ngap!(
            UEContextReleaseComplete,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            UserLocationInformation(location()),
            PDUSessionResourceListCxtRelCpl(PDUSessionResourceListCxtRelCpl(
                [5, 15]
                    .map(|id| PDUSessionResourceItemCxtRelCpl {
                        pdu_session_id: PDUSessionID(id),
                        ie_extensions: None,
                    })
                    .into()
            )),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            PDUSessionResourceSetupRequest,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            NAS_PDU(NAS.to_vec()),
            PDUSessionResourceSetupListSUReq(PDUSessionResourceSetupListSUReq(vec![
                to_set_up(5, Some(NAS.to_vec()), second),
                to_set_up(15, None, first),
            ])),
            UEAggregateMaximumBitRate(UEAggregateMaximumBitRate {
                ue_aggregate_maximum_bit_rate_dl: downlink,
                ue_aggregate_maximum_bit_rate_ul: uplink,
                ie_extensions: None,
            }),
        ),
        build_ngap!(
            PDUSessionResourceSetupResponse,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            PDUSessionResourceSetupListSURes(PDUSessionResourceSetupListSURes(vec![
                PDUSessionResourceSetupItemSURes {
                    pdu_session_id: PDUSessionID(5),
                    pdu_session_resource_setup_response_transfer: setup_response_transfer(false)
                        .into(),
                    ie_extensions: None,
                }
            ])),
            PDUSessionResourceFailedToSetupListSURes(PDUSessionResourceFailedToSetupListSURes(
                vec![PDUSessionResourceFailedToSetupItemSURes {
                    pdu_session_id: PDUSessionID(15),
                    pdu_session_resource_setup_unsuccessful_transfer: setup_failure_transfer()
                        .into(),
                    ie_extensions: None,
                }]
            )),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            PDUSessionResourceModifyRequest,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            PDUSessionResourceModifyListModReq(PDUSessionResourceModifyListModReq(vec![
                to_modify(5, Some(NAS.to_vec())),
                to_modify(15, None),
            ])),
        ),
        build_ngap!(
            PDUSessionResourceModifyResponse,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            PDUSessionResourceModifyListModRes(PDUSessionResourceModifyListModRes(vec![
                PDUSessionResourceModifyItemModRes {
                    pdu_session_id: PDUSessionID(5),
                    pdu_session_resource_modify_response_transfer: modify_response_transfer()
                        .into(),
                    ie_extensions: None,
                }
            ])),
            PDUSessionResourceFailedToModifyListModRes(PDUSessionResourceFailedToModifyListModRes(
                vec![PDUSessionResourceFailedToModifyItemModRes {
                    pdu_session_id: PDUSessionID(15),
                    pdu_session_resource_modify_unsuccessful_transfer: setup_failure_transfer()
                        .into(),
                    ie_extensions: None,
                }]
            )),
            UserLocationInformation(location()),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            PDUSessionResourceReleaseCommand,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            NAS_PDU(NAS.to_vec()),
            PDUSessionResourceToReleaseListRelCmd(PDUSessionResourceToReleaseListRelCmd(vec![
                PDUSessionResourceToReleaseItemRelCmd {
                    pdu_session_id: PDUSessionID(5),
                    pdu_session_resource_release_command_transfer: release_command_transfer()
                        .into(),
                    ie_extensions: None,
                }
            ])),
        ),
        build_ngap!(
            PDUSessionResourceReleaseResponse,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            PDUSessionResourceReleasedListRelRes(PDUSessionResourceReleasedListRelRes(vec![
                PDUSessionResourceReleasedItemRelRes {
                    pdu_session_id: PDUSessionID(5),
                    pdu_session_resource_release_response_transfer: release_response_transfer()
                        .into(),
                    ie_extensions: None,
                }
            ])),
            UserLocationInformation(location()),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            PDUSessionResourceNotify,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            PDUSessionResourceNotifyList(PDUSessionResourceNotifyList(vec![
                PDUSessionResourceNotifyItem {
                    pdu_session_id: PDUSessionID(6),
                    pdu_session_resource_notify_transfer: notify_transfer().into(),
                    ie_extensions: None,
                }
            ])),
            PDUSessionResourceReleasedListNot(PDUSessionResourceReleasedListNot(vec![
                PDUSessionResourceReleasedItemNot {
                    pdu_session_id: PDUSessionID(5),
                    pdu_session_resource_notify_released_transfer: release_command_transfer()
                        .into(),
                    ie_extensions: None,
                }
            ])),
            UserLocationInformation(location()),
        ),
        build_ngap!(
            NGReset,
            Cause(Cause::misc(CauseMisc::hardware_failure)),
            ResetType(ResetType::nG_Interface(ResetAll::reset_all)),
        ),
        build_ngap!(
            NGReset,
            Cause(Cause::misc(CauseMisc::om_intervention)),
            ResetType(ResetType::partOfNG_Interface(connections())),
        ),
        build_ngap!(
            NGResetAcknowledge,
            UE_associatedLogicalNG_connectionList(connections()),
            CriticalityDiagnostics(diagnostics()),
        ),
        build_ngap!(
            Paging,
            UEPagingIdentity(UEPagingIdentity::fiveG_S_TMSI(s_tmsi())),
            PagingDRX(PagingDRX::v64),
            TAIListForPaging(TAIListForPaging(vec![
                paged(tai(home, [0, 0, 1])),
                paged(tai(other, [1, 2, 3])),
            ])),
        ),
        build_ngap!(
            ErrorIndication,
            AMF_UE_NGAP_ID(AMF_UE_ID),
            RAN_UE_NGAP_ID(RAN_UE_ID),
            Cause(Cause::protocol(CauseProtocol::semantic_error)),
            CriticalityDiagnostics(diagnostics()),
            FiveG_S_TMSI(s_tmsi()),
        ),
    ];
    let mut messages: Vec<_> = messages.map(Result::unwrap).into();
    let last = messages.pop();
    messages.extend(handover());
    messages.extend(moved_tunnel());
    messages.extend(path_switch());
    messages.extend(last);
    messages
}

#[test]
fn every_message_has_the_same_octets() {
    let (ours, theirs) = (samples::ngap(), theirs());
    assert_eq!(ours.len(), theirs.len());
    for (ours, theirs) in ours.iter().zip(theirs) {
        assert_eq!(ours.encode().unwrap(), theirs.encode().unwrap(), "{ours:?}");
        // The other implementation knows which elements a message may have.
        assert!(theirs.check().unwrap().is_empty(), "{theirs}");
    }
}

/// Lists of more than 16,383 items are split, and the length of each part takes one octet,
/// two octets or the form for a fragment (X.691 §11.9.3.5 to §11.9.3.8).
#[test]
fn a_reset_of_any_length_has_the_same_octets() {
    let all: Vec<_> = (0..30_000).collect();
    for count in [1, 127, 128, 16_383, 16_384, 16_385, 30_000] {
        let numbers = &all[..count];
        let connections = numbers.iter().copied().map(ours::RanUeNgapId);
        let ours = ours::Message::from(ours::NgReset {
            cause: Some(ours::Cause::Misc(ours::CauseMisc::Unspecified)),
            reset: ours::ResetType::Connections(
                connections.map(ours::ConnectionIds::Ran).collect(),
            ),
        });
        let items = numbers.iter().map(|ran| connection(None, Some(*ran)));
        let list = UEAssociatedLogicalNGConnectionList(items.collect());
        let theirs = build_ngap!(
            NGReset,
            Cause(Cause::misc(CauseMisc::unspecified)),
            ResetType(ResetType::partOfNG_Interface(list)),
        );
        let octets = ours.encode().unwrap();
        assert!(octets == theirs.unwrap().encode().unwrap(), "{count}");
        assert!(
            ours::Message::decode(&octets).unwrap().message == ours,
            "{count}"
        );
    }
}

/// TS 38.413 §8.7.4.4.
#[test]
fn a_reset_can_have_items_without_a_number() {
    let reset = |items| {
        let list = UEAssociatedLogicalNGConnectionList(items);
        let message = build_ngap!(
            NGReset,
            Cause(Cause::misc(CauseMisc::unspecified)),
            ResetType(ResetType::partOfNG_Interface(list)),
        );
        let octets = message.unwrap().encode().unwrap();
        match ours::Message::decode(&octets)?.message {
            ours::Message::NgReset(reset) => Ok(reset.reset),
            other => panic!("{other:?}"),
        }
    };
    let named = |ids| Ok::<_, ours::DecodeError>(ours::ResetType::Connections(ids));
    let empty = || connection(None, None);
    let one = ours::ConnectionIds::Ran(RAN_UE_ID.into());
    let items = vec![empty(), connection(None, Some(RAN_UE_ID)), empty()];
    assert_eq!(reset(items), named(vec![one]));
    assert_eq!(reset(vec![empty()]), named(vec![]));
    // They count, so that a short message cannot claim a longer list.
    let most = || (0..65_536).map(|_| empty()).collect();
    assert_eq!(reset(most()), named(vec![]));
}

/// Only the letters and digits, because both sides write names in their own way.
fn plain(name: &impl std::fmt::Debug) -> String {
    let name = format!("{name:?}").to_lowercase();
    name.chars().filter(char::is_ascii_alphanumeric).collect()
}

fn their_cause(failure: &NGAPPDU<'_>) -> Result<Cause, Box<dyn std::error::Error>> {
    extract_ngap_ies!(failure, NGSetupFailure, req cause: Cause = Cause(cause));
    Ok(cause)
}

#[test]
fn every_cause_has_the_same_name() {
    let causes = (ours::CauseRadioNetwork::ALL.iter().copied())
        .map(ours::Cause::RadioNetwork)
        .chain(
            ours::CauseTransport::ALL
                .iter()
                .copied()
                .map(ours::Cause::Transport),
        )
        .chain(ours::CauseNas::ALL.iter().copied().map(ours::Cause::Nas))
        .chain(
            ours::CauseProtocol::ALL
                .iter()
                .copied()
                .map(ours::Cause::Protocol),
        )
        .chain(ours::CauseMisc::ALL.iter().copied().map(ours::Cause::Misc));
    for cause in causes {
        let message = ours::Message::from(ours::NgSetupFailure {
            cause: Some(cause),
            time_to_wait: None,
            diagnostics: None,
        });
        let octets = message.encode().unwrap();
        let theirs = NGAPPDU::decode(&octets).unwrap();
        // The ASN.1 has this misspelled.
        let theirs = plain(&their_cause(&theirs).unwrap()).replace("unkown", "unknown");
        assert_eq!(plain(&cause), theirs);
    }
}

/// A later release may add to every structure. Both sides skip that and read the
/// same value.
#[test]
fn additions_of_a_later_release() {
    let slice = |value: &str| -> Result<_, Box<dyn std::error::Error>> {
        let head = common::octets("00 04 40");
        let elements =
            common::octets("00 0004 000A00020001 005500020001 0026000403 7E0043 0000 00");
        let value = common::octets(value);
        let mut message = head;
        message.push(u8::try_from(elements.len() + 1 + value.len())?);
        message.extend(elements);
        message.push(u8::try_from(value.len())?);
        message.extend(value);

        let pdu = NGAPPDU::decode(&message)?;
        extract_ngap_ies!(pdu, DownlinkNASTransport,
            req slices: AllowedNSSAI = AllowedNSSAI(slices));
        let [slice] = &slices.0[..] else {
            panic!("{slices:?}");
        };
        let theirs = (
            slice.s_nssai.sst.0,
            slice.s_nssai.sd.as_ref().map(|sd| sd.0),
        );
        assert_eq!(theirs, ([1], None));

        let ours::Message::DownlinkNasTransport(ours) = ours::Message::decode(&message)?.message
        else {
            panic!("another message");
        };
        Ok(ours.allowed_slices.unwrap())
    };
    let expected = [rusty_core_types::Snssai::new(1, None)];
    // One slice, of type 1: as it is, with an addition after the extension marker,
    // and with an element 999 in `iE-Extensions` that may be ignored.
    assert_eq!(slice("00 01").unwrap(), expected);
    assert_eq!(slice("04 01 01 01 00").unwrap(), expected);
    assert_eq!(slice("01 01 0000 03E7 40 01 00").unwrap(), expected);
    // One that may not be ignored.
    let error = slice("01 01 0000 03E7 00 01 00").unwrap_err();
    let error = error.downcast::<ours::DecodeError>().unwrap();
    assert_eq!(error.elements()[0].id, 999);
}

/// What replaces other values of a 5QI than its priority, hints about the traffic, the number of a 4G
/// bearer and the direction of a flow.
#[test]
fn dropped_parts_of_flows_change_nothing() {
    let octets = setup_request_transfer(true);
    assert_ne!(octets, setup_request_transfer(false));
    let request = ours::SetupRequestTransfer::decode(&octets).unwrap();
    assert_eq!(request, samples::setup_request_transfer());

    let octets = modify_request_transfer(true);
    assert_ne!(octets, modify_request_transfer(false));
    let request = ours::ModifyRequestTransfer::decode(&octets).unwrap();
    assert_eq!(request, samples::modify_request_transfer());

    let octets = setup_response_transfer(true);
    assert_ne!(octets, setup_response_transfer(false));
    let response = ours::SetupResponseTransfer::decode(&octets).unwrap();
    assert_eq!(response, samples::setup_response_transfer());

    let octets = source_container(true);
    assert_ne!(octets, source_container(false));
    let container = ours::SourceContainer::decode(&octets).unwrap();
    assert_eq!(container, samples::source_container());
}

proptest! {
    /// The other implementation reads whatever we write, finds nothing wrong with
    /// it, and writes it in the same way.
    #[test]
    fn any_message(message in common::any::ngap_message()) {
        let octets = message.encode().unwrap();
        let theirs = NGAPPDU::decode(&octets).unwrap();
        prop_assert!(theirs.check().unwrap().is_empty());
        prop_assert_eq!(theirs.encode().unwrap(), octets);
    }

    /// The same for the parts that only the SMF and the gNB read.
    #[test]
    fn any_transfer(
        request in common::any::setup_request_transfer(),
        response in common::any::setup_response_transfer(),
        failure in common::any::setup_failure_transfer(),
        change in common::any::modify_request_transfer(),
        changed in common::any::modify_response_transfer(),
        notified in common::any::notify_transfer(),
        moved in common::any::modify_indication_transfer(),
        confirmed in common::any::modify_confirm_transfer(),
        accepted in common::any::handover_accepted_transfer(),
        command in common::any::handover_command_transfer(),
        container in common::any::source_container(),
        cause in common::any::cause(),
    ) {
        macro_rules! check {
            ($ours:expr, $theirs:ident) => {
                let ours::Transfer(octets) = $ours.encode().unwrap();
                let theirs: $theirs = oxirush_ngap::decode(&octets).unwrap();
                prop_assert_eq!(oxirush_ngap::encode(&theirs).unwrap(), octets);
            };
        }
        // Only this one is made of elements that can be there or not.
        let octets = request.encode().unwrap().0;
        let deviations = PDUSessionResourceSetupRequestTransfer::check(&octets).unwrap();
        prop_assert!(deviations.is_empty());
        check!(request, PDUSessionResourceSetupRequestTransfer);
        check!(response, PDUSessionResourceSetupResponseTransfer);
        check!(failure, PDUSessionResourceSetupUnsuccessfulTransfer);
        // It has the same fields.
        check!(failure, PDUSessionResourceModifyUnsuccessfulTransfer);
        let octets = change.encode().unwrap().0;
        let deviations = PDUSessionResourceModifyRequestTransfer::check(&octets).unwrap();
        prop_assert!(deviations.is_empty());
        check!(change, PDUSessionResourceModifyRequestTransfer);
        check!(changed, PDUSessionResourceModifyResponseTransfer);
        check!(notified, PDUSessionResourceNotifyTransfer);
        check!(moved, PDUSessionResourceModifyIndicationTransfer);
        check!(confirmed, PDUSessionResourceModifyConfirmTransfer);
        check!(accepted, HandoverRequestAcknowledgeTransfer);
        check!(container, SourceNGRANNodeToTargetNGRANNodeTransparentContainer);
        check!(command, HandoverCommandTransfer);
        let command = ours::ReleaseCommandTransfer { cause };
        check!(command, PDUSessionResourceReleaseCommandTransfer);
        // It has the same fields.
        check!(command, PDUSessionResourceNotifyReleasedTransfer);
    }
}
