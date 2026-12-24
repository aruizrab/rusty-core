//! Any message that these crates can express.

use std::num::NonZeroU8;

use proptest::{
    collection::vec,
    option::{of, weighted},
    prelude::*,
    sample::select,
};
use rusty_core_codec::{nas, ngap};
use rusty_core_types::{
    AmfId, ConcealedMsin, GnbId, Guami, Guti, Mcc, Mnc, Msin, Plmn, ProtectionScheme,
    RoutingIndicator, STmsi, SchemeOutput, Sd, Snssai, Suci, Tac, Tai, Tmsi,
};

fn plmn() -> impl Strategy<Value = Plmn> {
    (vec(0..10_u8, 3), vec(0..10_u8, 2..=3)).prop_map(|(mcc, mnc)| Plmn {
        mcc: Mcc::from_digits(mcc).unwrap(),
        mnc: Mnc::from_digits(mnc).unwrap(),
    })
}

fn tac() -> impl Strategy<Value = Tac> {
    (0..1_u32 << 24).prop_map(|code| Tac::new(code).unwrap())
}

fn tai() -> impl Strategy<Value = Tai> {
    (plmn(), tac()).prop_map(|(plmn, tac)| Tai { plmn, tac })
}

/// Areas of one network in half of the cases.
fn tais() -> impl Strategy<Value = Vec<Tai>> {
    let one_network = (plmn(), vec(tac(), 1..=16)).prop_map(|(plmn, codes)| {
        let areas = codes.into_iter().map(|tac| Tai { plmn, tac });
        areas.collect()
    });
    prop_oneof![one_network, vec(tai(), 1..=16)]
}

fn guami() -> impl Strategy<Value = Guami> {
    (plmn(), any::<u8>(), 0..1_u16 << 10, 0..1_u8 << 6).prop_map(|(plmn, region, set, pointer)| {
        let amf = AmfId::new(region, set, pointer).unwrap();
        Guami { plmn, amf }
    })
}

fn guti() -> impl Strategy<Value = Guti> {
    (guami(), any::<u32>()).prop_map(|(guami, tmsi)| Guti {
        guami,
        tmsi: Tmsi(tmsi),
    })
}

fn s_tmsi() -> impl Strategy<Value = STmsi> {
    guti().prop_map(Guti::s_tmsi)
}

fn gnb_id() -> impl Strategy<Value = GnbId> {
    (any::<u32>(), 22..=32_u8)
        .prop_map(|(value, bits)| GnbId::new(value >> (32 - bits), bits).unwrap())
}

fn slices(max: usize) -> impl Strategy<Value = Vec<Snssai>> {
    let slice = (any::<u8>(), of(0..1_u32 << 24))
        .prop_map(|(sst, sd)| Snssai::new(sst, sd.map(|sd| Sd::new(sd).unwrap())));
    vec(slice, 1..=max)
}

fn suci() -> impl Strategy<Value = Suci> {
    let null = vec(0..10_u8, 1..=9)
        .prop_map(|digits| SchemeOutput::Null(Msin::from_digits(digits).unwrap()));
    // The shortest output of each scheme. For the profiles that is a public key, a
    // tag of 8 octets (TS 33.501 §C.3.4) and 1 to 5 octets, which hold the MSIN.
    // Key 255 is reserved (TS 24.501 §9.11.3.4).
    let schemes = select(&[(1_u8, 41), (2, 42), (12, 1), (15, 1)]);
    let concealed = (schemes, 1..255_u8, vec(any::<u8>(), 46)).prop_map(
        |((scheme, shortest), key, mut output)| {
            output.truncate(shortest + usize::from(key % 5));
            let key = NonZeroU8::new(key).unwrap();
            let scheme = ProtectionScheme::new(scheme).unwrap();
            SchemeOutput::Concealed(ConcealedMsin::new(scheme, key, output).unwrap())
        },
    );
    let routing =
        vec(0..10_u8, 1..=4).prop_map(|digits| RoutingIndicator::from_digits(digits).unwrap());
    (plmn(), routing, prop_oneof![null, concealed])
        .prop_map(|(home, routing, output)| Suci::new(home, routing, output).unwrap())
}

fn name() -> impl Strategy<Value = ngap::NodeName> {
    "[A-Za-z0-9 '()+,./:=?-]{1,150}".prop_map(|name| name.as_str().try_into().unwrap())
}

fn plmn_support() -> impl Strategy<Value = ngap::PlmnSupport> {
    (plmn(), slices(20)).prop_map(|(plmn, slices)| ngap::PlmnSupport { plmn, slices })
}

fn supported_ta() -> impl Strategy<Value = ngap::SupportedTa> {
    (tac(), vec(plmn_support(), 1..=12)).prop_map(|(tac, plmns)| ngap::SupportedTa { tac, plmns })
}

fn location() -> impl Strategy<Value = ngap::UserLocation> {
    (plmn(), gnb_id(), any::<u16>(), tai(), any::<Option<u32>>()).prop_map(
        |(cell_plmn, gnb, cell, tai, time_stamp)| {
            // The gNB identity leaves 4 to 14 of the 36 bits.
            let cell = cell % (1 << (36 - gnb.bits()));
            ngap::UserLocation {
                cell_plmn,
                cell: ngap::CellIdentity::new(gnb, cell).unwrap(),
                tai,
                time_stamp,
            }
        },
    )
}

pub(crate) fn cause() -> impl Strategy<Value = ngap::Cause> {
    use ngap::Cause;
    prop_oneof![
        select(ngap::CauseRadioNetwork::ALL).prop_map(Cause::RadioNetwork),
        select(ngap::CauseTransport::ALL).prop_map(Cause::Transport),
        select(ngap::CauseNas::ALL).prop_map(Cause::Nas),
        select(ngap::CauseProtocol::ALL).prop_map(Cause::Protocol),
        select(ngap::CauseMisc::ALL).prop_map(Cause::Misc),
    ]
}

fn criticality() -> impl Strategy<Value = ngap::Criticality> + Clone {
    use ngap::Criticality::{Ignore, Notify, Reject};
    select(&[Reject, Ignore, Notify])
}

fn diagnostics() -> impl Strategy<Value = ngap::CriticalityDiagnostics> {
    use ngap::TriggeringMessage::{Initiating, SuccessfulOutcome, UnsuccessfulOutcome};
    let message = select(&[Initiating, SuccessfulOutcome, UnsuccessfulOutcome]);
    let element = (criticality(), any::<u16>(), select(ngap::IeError::ALL)).prop_map(
        |(criticality, id, error)| ngap::IeDiagnostics {
            criticality,
            id,
            error,
        },
    );
    let elements = prop_oneof![4 => vec(element.clone(), 0..5), 1 => vec(element, 0..=256)];
    (
        any::<Option<u8>>(),
        of(message),
        of(criticality()),
        elements,
    )
        .prop_map(
            |(procedure_code, triggering_message, procedure_criticality, elements)| {
                ngap::CriticalityDiagnostics {
                    procedure_code,
                    triggering_message,
                    procedure_criticality,
                    elements,
                }
            },
        )
}

/// Any number that both sides of N2 can give a phone.
fn ue_ids() -> impl Strategy<Value = (ngap::AmfUeNgapId, ngap::RanUeNgapId)> {
    let bits = 0..=40_u32;
    (any::<u64>(), bits, any::<u32>(), 0..32_u32).prop_map(|(amf, amf_bits, ran, shift)| {
        let amf = amf & ((1 << amf_bits) - 1);
        (amf.try_into().unwrap(), (ran >> shift).into())
    })
}

/// Mostly short, sometimes so long that its length takes more octets.
fn nas_octets() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        8 => vec(any::<u8>(), 1..200),
        1 => vec(any::<u8>(), 200..20_000),
        1 => vec(any::<u8>(), 65_000..=65_535),
    ]
}

#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
pub(crate) fn ngap_message() -> impl Strategy<Value = ngap::Message> {
    let nas = || nas_octets().prop_map(ngap::NasPdu);
    let gnb = (plmn(), gnb_id()).prop_map(|(plmn, gnb)| ngap::GlobalGnbId { plmn, gnb });
    let served = (guami(), weighted(0.2, name()))
        .prop_map(|(guami, backup_amf)| ngap::ServedGuami { guami, backup_amf });
    let capabilities = any::<[u16; 4]>().prop_map(|[a, b, c, d]| ngap::UeSecurityCapabilities {
        nr_encryption: a,
        nr_integrity: b,
        eutra_encryption: c,
        eutra_integrity: d,
    });
    let released = ue_ids().prop_flat_map(|(amf, ran)| {
        prop_oneof![
            Just(ngap::UeNgapIds::Pair { amf, ran }),
            Just(ngap::UeNgapIds::Amf(amf)),
        ]
    });
    prop_oneof![
        (
            gnb,
            of(name()),
            vec(supported_ta(), 1..4),
            select(ngap::PagingDrx::ALL)
        )
            .prop_map(|(gnb, name, tracking_areas, drx)| {
                ngap::NgSetupRequest {
                    gnb,
                    name,
                    tracking_areas,
                    default_paging_drx: Some(drx),
                }
                .into()
            }),
        (
            name(),
            vec(served, 1..5),
            any::<u8>(),
            vec(plmn_support(), 1..=12),
            of(diagnostics())
        )
            .prop_map(|(name, served_guamis, capacity, plmns, diagnostics)| {
                ngap::NgSetupResponse {
                    name,
                    served_guamis,
                    relative_capacity: Some(capacity),
                    plmns,
                    diagnostics,
                }
                .into()
            }),
        (
            cause(),
            of(select(ngap::TimeToWait::ALL)),
            of(diagnostics())
        )
            .prop_map(|(cause, time_to_wait, diagnostics)| {
                ngap::NgSetupFailure {
                    cause: Some(cause),
                    time_to_wait,
                    diagnostics,
                }
                .into()
            }),
        (
            ue_ids(),
            nas(),
            location(),
            select(ngap::RrcEstablishmentCause::ALL),
            of(s_tmsi()),
            any::<bool>(),
            of(slices(8))
        )
            .prop_map(
                |((_, ran_ue_id), nas, location, cause, s_tmsi, context_requested, slices)| {
                    ngap::InitialUeMessage {
                        ran_ue_id,
                        nas,
                        location,
                        establishment_cause: Some(cause),
                        s_tmsi,
                        context_requested,
                        allowed_slices: slices,
                    }
                    .into()
                }
            ),
        (ue_ids(), nas(), of(slices(8))).prop_map(|((amf_ue_id, ran_ue_id), nas, slices)| {
            ngap::DownlinkNasTransport {
                amf_ue_id,
                ran_ue_id,
                nas,
                allowed_slices: slices,
            }
            .into()
        }),
        (ue_ids(), nas(), location()).prop_map(|((amf_ue_id, ran_ue_id), nas, location)| {
            ngap::UplinkNasTransport {
                amf_ue_id,
                ran_ue_id,
                nas,
                location: Some(location),
            }
            .into()
        }),
        (
            ue_ids(),
            guami(),
            slices(8),
            capabilities,
            any::<[u8; 32]>(),
            of(nas())
        )
            .prop_map(
                |((amf_ue_id, ran_ue_id), guami, allowed_slices, capabilities, key, nas)| {
                    ngap::InitialContextSetupRequest {
                        amf_ue_id,
                        ran_ue_id,
                        guami,
                        allowed_slices,
                        security_capabilities: capabilities,
                        key: ngap::KGnb::from_bytes(key),
                        nas,
                    }
                    .into()
                }
            ),
        (ue_ids(), of(diagnostics())).prop_map(|((amf_ue_id, ran_ue_id), diagnostics)| {
            ngap::InitialContextSetupResponse {
                amf_ue_id,
                ran_ue_id,
                diagnostics,
            }
            .into()
        }),
        (ue_ids(), cause(), of(diagnostics())).prop_map(
            |((amf_ue_id, ran_ue_id), cause, diagnostics)| {
                ngap::InitialContextSetupFailure {
                    amf_ue_id,
                    ran_ue_id,
                    cause: Some(cause),
                    diagnostics,
                }
                .into()
            }
        ),
        (ue_ids(), cause()).prop_map(|((amf_ue_id, ran_ue_id), cause)| {
            ngap::UeContextReleaseRequest {
                amf_ue_id,
                ran_ue_id,
                cause: Some(cause),
            }
            .into()
        }),
        (released, cause()).prop_map(|(ue_ids, cause)| {
            ngap::UeContextReleaseCommand {
                ue_ids,
                cause: Some(cause),
            }
            .into()
        }),
        (ue_ids(), of(location()), of(diagnostics())).prop_map(
            |((amf_ue_id, ran_ue_id), location, diagnostics)| {
                ngap::UeContextReleaseComplete {
                    amf_ue_id,
                    ran_ue_id,
                    location,
                    diagnostics,
                }
                .into()
            }
        ),
        (of(ue_ids()), of(cause()), of(diagnostics()), of(s_tmsi())).prop_map(
            |(ids, cause, diagnostics, s_tmsi)| {
                let (amf_ue_id, ran_ue_id) = ids.unzip();
                ngap::ErrorIndication {
                    amf_ue_id,
                    ran_ue_id,
                    cause,
                    diagnostics,
                    s_tmsi,
                }
                .into()
            }
        ),
    ]
}

fn key_set() -> impl Strategy<Value = nas::KeySet> {
    (0..7_u8).prop_map(|id| nas::KeySet::native(id).unwrap())
}

fn identity() -> impl Strategy<Value = nas::MobileIdentity> {
    prop_oneof![
        suci().prop_map(nas::MobileIdentity::Suci),
        guti().prop_map(nas::MobileIdentity::Guti),
    ]
}

fn capability() -> impl Strategy<Value = nas::UeSecurityCapability> {
    (any::<[u8; 2]>(), of(any::<[u8; 2]>())).prop_map(|([ea, ia], eutra)| {
        let nr = nas::UeSecurityCapability::nr(ea, ia);
        eutra.map_or(nr.clone(), |[ea, ia]| nr.with_eutra(ea, ia))
    })
}

fn timer() -> impl Strategy<Value = nas::Timer> {
    prop_oneof![
        Just(nas::Timer::Deactivated),
        (
            1..32_u64,
            select(&[2_u64, 30, 60, 600, 3600, 36_000, 1_152_000])
        )
            .prop_map(|(count, unit)| nas::Timer::Seconds(count * unit)),
    ]
}

#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
pub(crate) fn nas_message() -> impl Strategy<Value = nas::Message> {
    use nas::{AccessType, Algorithm, IdentityType, RegistrationKind};

    let container = || of(nas_octets().prop_map(nas::NasContainer));
    let gmm_cause = || select(nas::GmmCause::ALL);
    let algorithm = || select(&Algorithm::ALL);
    let kind = select(&[
        RegistrationKind::Initial,
        RegistrationKind::MobilityUpdate,
        RegistrationKind::PeriodicUpdate,
        RegistrationKind::Emergency,
        RegistrationKind::SnpnOnboarding,
        RegistrationKind::DisasterRoamingUpdate,
        RegistrationKind::DisasterRoamingInitial,
    ]);
    let access = select(&[
        AccessType::ThreeGpp,
        AccessType::NonThreeGpp,
        AccessType::Both,
    ]);
    let identity_type = select(&[
        IdentityType::Suci,
        IdentityType::Guti,
        IdentityType::Imei,
        IdentityType::STmsi,
        IdentityType::Imeisv,
        IdentityType::MacAddress,
        IdentityType::Eui64,
    ]);
    prop_oneof![
        (
            kind,
            any::<bool>(),
            of(key_set()),
            identity(),
            of(capability()),
            of(slices(8)),
            container()
        )
            .prop_map(
                |(kind, follow_on, key_set, identity, capability, slices, container)| {
                    nas::RegistrationRequest {
                        kind,
                        follow_on,
                        key_set,
                        identity,
                        security_capability: capability,
                        requested_slices: slices,
                        container,
                    }
                    .into()
                }
            ),
        (access, of(guti()), of(tais()), of(slices(8)), of(timer())).prop_map(
            |(access, guti, tracking_areas, allowed_slices, timer)| {
                nas::RegistrationAccept {
                    access,
                    guti,
                    tracking_areas,
                    allowed_slices,
                    periodic_update_timer: timer,
                }
                .into()
            }
        ),
        Just(nas::RegistrationComplete.into()),
        gmm_cause().prop_map(|cause| nas::RegistrationReject { cause }.into()),
        (key_set(), vec(any::<u8>(), 2..=255), any::<[[u8; 16]; 2]>()).prop_map(
            |(key_set, abba, [rand, autn])| {
                nas::AuthenticationRequest {
                    key_set,
                    abba,
                    rand,
                    autn,
                }
                .into()
            }
        ),
        any::<[u8; 16]>().prop_map(|res_star| nas::AuthenticationResponse { res_star }.into()),
        Just(nas::AuthenticationReject.into()),
        (gmm_cause(), any::<[u8; 14]>()).prop_map(|(cause, auts)| {
            let auts = (cause == nas::GmmCause::SynchronizationFailure).then_some(auts);
            nas::AuthenticationFailure { cause, auts }.into()
        }),
        identity_type.prop_map(|identity| nas::IdentityRequest { identity }.into()),
        of(identity()).prop_map(|identity| nas::IdentityResponse { identity }.into()),
        (
            algorithm(),
            algorithm(),
            key_set(),
            capability(),
            any::<bool>()
        )
            .prop_map(
                |(ciphering, integrity, key_set, replayed_capability, resend_request)| {
                    nas::SecurityModeCommand {
                        ciphering,
                        integrity,
                        key_set,
                        replayed_capability,
                        resend_request,
                    }
                    .into()
                }
            ),
        container().prop_map(|container| nas::SecurityModeComplete { container }.into()),
        gmm_cause().prop_map(|cause| nas::SecurityModeReject { cause }.into()),
        gmm_cause().prop_map(|cause| nas::GmmStatus { cause }.into()),
    ]
}
