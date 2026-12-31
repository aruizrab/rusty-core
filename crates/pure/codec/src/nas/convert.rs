//! Between our types and those of the crate that knows the octets of TS 24.501.
//!
//! Everything here is fallible in both directions, because the two sides do not
//! check the same things.

use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use core::num::{NonZeroU8, NonZeroU16};

use oxirush_nas::{identity as wire_id, nas_5gs as wire};
use rusty_core_types::{
    AmfId, ConcealedMsin, Dnn, Gather as _, Guami, Guti, Imeisv, Mcc, Mnc, Msin, PduSessionId,
    Plmn, ProtectionScheme, RoutingIndicator, STmsi, SchemeOutput, Sd, Snssai, Suci, Tac, Tai,
    Tmsi, collections::BTreeSet,
};

use super::{
    AccessType, DecodeError, EncodeError, GmmCause, IdentityType, KeySet, MobileIdentity,
    RefusedSlice, RegistrationKind, RequestType, ServiceType, SliceRefusal, Timer,
    UeSecurityCapability,
    sm::{back_off_from_wire, back_off_to_wire},
};

/// Slices in an allowed or requested NSSAI (TS 24.501 §9.11.3.37).
const MAX_SLICES: usize = 8;
/// Tracking areas that one list can hold (TS 24.501 §9.11.3.9).
const MAX_TRACKING_AREAS: usize = 16;

/// Text of digits, each from 0 to 9.
fn text(digits: impl Iterator<Item = u8>) -> String {
    digits.map(|digit| char::from(b'0' + digit)).collect()
}

fn plmn_from_wire(plmn: wire_id::Plmn) -> Option<Plmn> {
    Some(Plmn {
        mcc: plmn.mcc().parse::<Mcc>().ok()?,
        mnc: plmn.mnc().parse::<Mnc>().ok()?,
    })
}

fn plmn_to_wire(plmn: Plmn) -> Option<wire_id::Plmn> {
    wire_id::Plmn::new(&text(plmn.mcc.digits()), &text(plmn.mnc.digits())).ok()
}

fn guti_from_wire(guti: &wire_id::Guti5g) -> Option<Guti> {
    Some(Guti {
        guami: Guami {
            plmn: plmn_from_wire(guti.plmn())?,
            amf: AmfId::new(guti.amf_region_id(), guti.amf_set_id(), guti.amf_pointer()).ok()?,
        },
        tmsi: Tmsi(guti.tmsi()),
    })
}

fn guti_to_wire(guti: Guti) -> Option<wire_id::Guti5g> {
    let amf = guti.guami.amf;
    wire_id::Guti5g::new(
        plmn_to_wire(guti.guami.plmn)?,
        amf.region(),
        amf.set(),
        amf.pointer(),
        guti.tmsi.0,
    )
    .ok()
}

fn suci_from_wire(suci: &wire_id::ImsiSuci) -> Option<Suci> {
    let output = if let Some(msin) = suci.msin() {
        SchemeOutput::Null(msin.parse::<Msin>().ok()?)
    } else {
        SchemeOutput::Concealed(
            ConcealedMsin::new(
                ProtectionScheme::new(suci.protection_scheme().identifier()).ok()?,
                NonZeroU8::new(suci.home_network_public_key_identifier())?,
                suci.concealed_output()?.to_vec(),
            )
            .ok()?,
        )
    };
    let routing_indicator: RoutingIndicator = suci.routing_indicator().as_str().parse().ok()?;
    let suci = Suci::new(plmn_from_wire(suci.plmn())?, routing_indicator, output).ok()?;
    // Reading does not check that the output has a length that the scheme gives,
    // but writing does.
    suci_to_wire(&suci)?;
    Some(suci)
}

fn suci_to_wire(suci: &Suci) -> Option<wire_id::ImsiSuci> {
    let plmn = plmn_to_wire(suci.home())?;
    let routing_indicator =
        wire_id::RoutingIndicator::new(&text(suci.routing_indicator().digits())).ok()?;
    match suci.output() {
        SchemeOutput::Null(msin) => {
            wire_id::ImsiSuci::null(plmn, routing_indicator, &text(msin.digits())).ok()
        }
        SchemeOutput::Concealed(msin) => wire_id::ImsiSuci::concealed(
            plmn,
            routing_indicator,
            wire_id::ProtectionScheme::new(msin.scheme().number()).ok()?,
            msin.key_id().get(),
            msin.output().to_vec(),
        )
        .ok(),
    }
}

/// Reads an identity, which is `None` for "no identity".
pub(super) fn identity_from_wire(
    identity: &wire::MobileIdentity,
) -> Result<Option<MobileIdentity>, DecodeError> {
    use wire_id::MobileIdentityType5gs as Type;
    let identity = match identity.identity_type() {
        Some(Type::NoIdentity) => return Ok(None),
        Some(Type::Suci) => match identity.as_suci() {
            Some(wire_id::Suci::Imsi(suci)) => suci_from_wire(&suci)
                .map(MobileIdentity::Suci)
                .ok_or(DecodeError::InvalidMandatory),
            Some(_) => Err(DecodeError::UnsupportedIdentity),
            None => Err(DecodeError::InvalidMandatory),
        },
        Some(Type::Guti) => (identity.as_guti())
            .and_then(|guti| guti_from_wire(&guti))
            .map(MobileIdentity::Guti)
            .ok_or(DecodeError::InvalidMandatory),
        _ => Err(DecodeError::UnsupportedIdentity),
    };
    identity.map(Some)
}

pub(super) fn identity_to_wire(
    identity: &MobileIdentity,
) -> Result<wire::MobileIdentity, EncodeError> {
    let wire = match identity {
        MobileIdentity::Suci(suci) => suci_to_wire(suci)
            .and_then(|suci| wire::MobileIdentity::from_suci(&wire_id::Suci::Imsi(suci)).ok()),
        MobileIdentity::Guti(guti) => guti_to_wire(*guti).map(wire::MobileIdentity::from_guti),
        // Only an Identity Response can say who the device is, see `response_to_wire`.
        MobileIdentity::Imei(_) | MobileIdentity::Imeisv(_) => None,
    };
    wire.ok_or(EncodeError::Invalid("identity"))
}

/// Reads the identity in an Identity Response, which can also be that of the device.
pub(super) fn response_from_wire(
    identity: &wire::MobileIdentity,
) -> Result<Option<MobileIdentity>, DecodeError> {
    use wire_id::MobileIdentityType5gs as Type;
    let device = match identity.identity_type() {
        Some(Type::Imei) => (identity.as_imei())
            // The fifteenth digit is spare (TS 23.003 §6.2.1).
            .and_then(|imei| imei.as_str().get(..14)?.parse().ok())
            .map(MobileIdentity::Imei),
        Some(Type::Imeisv) => (identity.as_imeisv())
            .and_then(|imeisv| Imeisv::from_digits(imeisv.as_str()).ok())
            .map(MobileIdentity::Imeisv),
        _ => return identity_from_wire(identity),
    };
    device.map(Some).ok_or(DecodeError::InvalidMandatory)
}

/// Writes what [`response_from_wire`] reads.
pub(super) fn response_to_wire(
    identity: &MobileIdentity,
) -> Result<wire::MobileIdentity, EncodeError> {
    let device = match identity {
        MobileIdentity::Imei(imei) => wire::MobileIdentity::from_imei_tac_snr(&imei.to_string()),
        MobileIdentity::Imeisv(imeisv) => wire::MobileIdentity::from_imeisv(&imeisv.digits()),
        MobileIdentity::Suci(_) | MobileIdentity::Guti(_) => return identity_to_wire(identity),
    };
    device.map_err(|_| EncodeError::Invalid("identity"))
}

/// Reads a 5G-S-TMSI, which has to be one where the clause names no other identity.
pub(super) fn s_tmsi_from_wire(identity: &wire::MobileIdentity) -> Result<STmsi, DecodeError> {
    (identity.as_s_tmsi())
        .and_then(|id| STmsi::new(id.amf_set_id(), id.amf_pointer(), Tmsi(id.tmsi())).ok())
        .ok_or(DecodeError::InvalidMandatory)
}

pub(super) fn s_tmsi_to_wire(id: STmsi) -> Result<wire::MobileIdentity, EncodeError> {
    wire_id::STmsi5g::new(id.set(), id.pointer(), id.tmsi().0)
        .map(wire::MobileIdentity::from_s_tmsi)
        .map_err(|_| EncodeError::Invalid("identity"))
}

/// The numbers out of 1 to 15 whose bit is set in an element that is coded like the PDU
/// session status (§9.11.3.44). A session has no other number.
pub(super) fn sessions_from_wire(numbers: Vec<u8>) -> BTreeSet<PduSessionId> {
    let sessions = numbers.into_iter().map(PduSessionId::new);
    sessions.filter_map(Result::ok).gather()
}

pub(super) fn sessions_to_wire(sessions: &BTreeSet<PduSessionId>) -> Vec<u8> {
    sessions.iter().map(|session| session.get()).collect()
}

/// Pairs that stand for each other, in both directions.
macro_rules! same {
    ($ours:ident, $wire:ty, $to_wire:ident, $from_wire:ident:
        $($our:ident = $their:ident),* $(,)?) => {
        pub(super) const fn $to_wire(ours: $ours) -> $wire {
            match ours {
                $($ours::$our => <$wire>::$their,)*
            }
        }

        pub(super) const fn $from_wire(wire: $wire) -> Option<$ours> {
            match wire {
                $(<$wire>::$their => Some($ours::$our),)*
                #[allow(
                    clippy::allow_attributes,
                    unreachable_patterns,
                    reason = "unreachable only where every value has a pair"
                )]
                _ => None,
            }
        }
    };
}
pub(super) use same;

same!(IdentityType, wire_id::MobileIdentityType5gs, identity_type_to_wire, identity_type_from_wire:
    Suci = Suci, Guti = Guti, Imei = Imei, STmsi = STmsi, Imeisv = Imeisv,
    MacAddress = MacAddress, Eui64 = Eui64);

same!(RegistrationKind, wire::RegistrationTypeValue, kind_to_wire, kind_from_wire:
    Initial = InitialRegistration,
    MobilityUpdate = MobilityRegistrationUpdating,
    PeriodicUpdate = PeriodicRegistrationUpdating,
    Emergency = EmergencyRegistration,
    SnpnOnboarding = SnpnOnboardingRegistration,
    DisasterRoamingUpdate = DisasterRoamingMobilityRegistrationUpdating,
    DisasterRoamingInitial = DisasterRoamingInitialRegistration);

same!(RequestType, wire::RequestTypeValue, request_value, request:
    Initial = InitialRequest,
    Existing = ExistingPduSession,
    InitialEmergency = InitialEmergencyRequest,
    ExistingEmergency = ExistingEmergencyPduSession,
    Modification = ModificationRequest,
    MultiAccess = MaPduRequest);

same!(ServiceType, wire::ServiceTypeValue, service_value, service:
    Signalling = Signalling,
    Data = Data,
    MobileTerminated = MobileTerminatedServices,
    Emergency = EmergencyServices,
    EmergencyFallback = EmergencyServicesFallback,
    HighPriority = HighPriorityAccess,
    ElevatedSignalling = ElevatedSignalling);

/// Reads what a phone wants. A value that is not in use counts as another one
/// (§9.11.3.50), and one that is reserved as [`ServiceType::Signalling`].
pub(super) fn service_from_wire(wire: wire::ServiceType) -> ServiceType {
    service(wire.service_type().effective()).unwrap_or(ServiceType::Signalling)
}

pub(super) fn service_to_wire(kind: ServiceType) -> wire::ServiceType {
    wire::ServiceType::from_service_type(service_value(kind))
}

/// Reads what an uplink message wants. A value that is not in use stands for
/// [`RequestType::Initial`] (§9.11.3.47).
pub(super) fn request_from_wire(wire: wire::RequestType) -> RequestType {
    request(wire.request_type().effective()).unwrap_or(RequestType::Initial)
}

pub(super) fn request_to_wire(kind: RequestType) -> wire::RequestType {
    wire::RequestType::from_request_type(request_value(kind))
}

same!(AccessType, wire::RegistrationResultValue, access_to_wire, access_from_wire:
    ThreeGpp = ThreeGppAccess,
    NonThreeGpp = Non3GppAccess,
    Both = ThreeGppAccessAndNon3GppAccess);

same!(AccessType, wire::DeregistrationAccessType, left_access_to_wire, left_access_from_wire:
    ThreeGpp = ThreeGppAccess,
    NonThreeGpp = Non3GppAccess,
    Both = ThreeGppAccessAndNon3GppAccess);

pub(super) fn cause_from_wire(cause: wire::GmmCause) -> GmmCause {
    GmmCause::from_code(cause.value)
}

pub(super) fn cause_to_wire(cause: GmmCause) -> wire::GmmCause {
    wire::GmmCause::new(cause.code())
}

pub(super) const fn key_set_from_wire(set: wire::KeySetIdentifier) -> Option<KeySet> {
    KeySet::new(set.value & 0x07, set.value & 0x08 != 0)
}

pub(super) fn key_set_to_wire(set: Option<KeySet>) -> wire::KeySetIdentifier {
    // 7 says that there is no key set (§9.11.3.32).
    wire::KeySetIdentifier::new(set.map_or(7, |set| u8::from(set.mapped) << 3 | set.id))
}

pub(super) fn capability_from_wire(
    capability: &wire::UeSecurityCapability,
) -> Option<UeSecurityCapability> {
    let [nr_encryption, nr_integrity, rest @ ..] = capability.value.as_slice() else {
        return None;
    };
    // Octets 5 to 10 come in pairs (§9.11.3.54).
    if rest.len() > 6 || rest.len() % 2 != 0 {
        return None;
    }
    Some(UeSecurityCapability {
        nr_encryption: *nr_encryption,
        nr_integrity: *nr_integrity,
        rest: rest.to_vec(),
    })
}

pub(super) fn capability_to_wire(capability: &UeSecurityCapability) -> wire::UeSecurityCapability {
    let mut value = [capability.nr_encryption, capability.nr_integrity].to_vec();
    value.extend_from_slice(&capability.rest);
    wire::UeSecurityCapability::new(value)
}

fn three_octets(value: u32) -> [u8; 3] {
    let [_, octets @ ..] = value.to_be_bytes();
    octets
}

/// Reads the first 8 slices, as §9.11.3.37 asks of a phone. The slices of the home
/// network that they stand for are dropped.
pub(super) fn slices_from_wire(slices: &wire::Nssai) -> Option<Vec<Snssai>> {
    let slices = slices.parse_allowed();
    if slices.is_empty() {
        return None;
    }
    let slices = slices
        .into_iter()
        .map(|slice| slice_from_parts(slice.sst, slice.sd));
    slices.collect()
}

fn slice_from_parts(sst: u8, sd: Option<[u8; 3]>) -> Option<Snssai> {
    let sd = sd.map(|[a, b, c]| Sd::new(u32::from_be_bytes([0, a, b, c])));
    Some(Snssai::new(sst, sd.transpose().ok()?))
}

/// Reads one slice. The slice of the home network that it stands for is dropped.
pub(super) fn slice_from_wire(slice: &wire::SNssai) -> Option<Snssai> {
    let slice = slice.parse()?;
    slice_from_parts(slice.sst, slice.sd)
}

pub(super) fn slice_to_wire(slice: Snssai) -> wire::SNssai {
    wire::SNssai::from_sst_sd(slice.sst(), slice.sd().map(|sd| three_octets(sd.get())))
}

pub(super) fn dnn_from_wire(dnn: &wire::Dnn) -> Option<Dnn> {
    dnn.as_string()?.parse().ok()
}

pub(super) fn dnn_to_wire(dnn: &Dnn) -> Result<wire::Dnn, EncodeError> {
    wire::Dnn::from_string(dnn.as_str()).map_err(|_| EncodeError::Invalid("dnn"))
}

/// Writes 1 to 8 slices.
pub(super) fn slices_to_wire(
    slices: &[Snssai],
    field: &'static str,
) -> Result<wire::Nssai, EncodeError> {
    if slices.is_empty() || slices.len() > MAX_SLICES {
        return Err(EncodeError::Invalid(field));
    }
    let slices: Vec<_> = slices.iter().copied().map(slice_to_wire).collect();
    wire::Nssai::from_snssais(&slices).map_err(|_| EncodeError::Invalid(field))
}

/// Reads the first 8 slices, as §9.11.3.46 asks of a phone. One with a reserved cause says
/// nothing that the phone could act on, so it is dropped.
pub(super) fn refused_from_wire(refused: &wire::RejectedNssai) -> Vec<RefusedSlice> {
    use wire::RejectedNssaiCause as Cause;

    let refused = refused.entries().into_iter();
    let refused = refused.filter_map(|(cause, slice)| {
        Some(RefusedSlice {
            slice: slice_from_parts(slice.sst, slice.sd)?,
            reason: match cause {
                Cause::NotAvailableInPlmnOrSnpn => SliceRefusal::NotInNetwork,
                Cause::NotAvailableInRegistrationArea => SliceRefusal::NotInArea,
                Cause::AuthenticationOrAuthorizationFailedOrRevoked => {
                    SliceRefusal::NotAuthenticated
                }
                _ => return None,
            },
        })
    });
    refused.collect()
}

/// Writes up to 8 slices. Without any, there is no element.
pub(super) fn refused_to_wire(
    refused: &[RefusedSlice],
) -> Result<Option<wire::RejectedNssai>, EncodeError> {
    use wire::RejectedNssaiCause as Cause;

    const INVALID: EncodeError = EncodeError::Invalid("refused_slices");
    if refused.is_empty() {
        return Ok(None);
    }
    let slices: Vec<_> = refused.iter().map(|it| slice_to_wire(it.slice)).collect();
    let causes = refused.iter().map(|it| match it.reason {
        SliceRefusal::NotInNetwork => Ok(Cause::NotAvailableInPlmnOrSnpn),
        SliceRefusal::NotInArea => Ok(Cause::NotAvailableInRegistrationArea),
        SliceRefusal::NotAuthenticated => Ok(Cause::AuthenticationOrAuthorizationFailedOrRevoked),
        SliceRefusal::TooManyPhones { .. } => Err(INVALID),
    });
    let causes = causes.collect::<Result<Vec<_>, _>>()?;
    let entries: Vec<_> = causes.into_iter().zip(&slices).collect();
    wire::RejectedNssai::from_entries(&entries)
        .map(Some)
        .map_err(|_| INVALID)
}

/// Reads the first 8 slices of an extended list (§9.11.3.75), like [`refused_from_wire`].
pub(super) fn refused_from_extended(refused: &wire::ExtendedRejectedNssai) -> Vec<RefusedSlice> {
    use wire::ExtendedRejectedSNssaiCause as Cause;

    let mut slices = Vec::new();
    for list in refused.partial_lists() {
        let back_off = list.back_off_timer.as_ref().and_then(back_off_from_wire);
        slices.extend(list.rejected.iter().filter_map(|it| {
            let slice = it.parsed_s_nssai()?;
            Some(RefusedSlice {
                slice: slice_from_parts(slice.sst, slice.sd)?,
                reason: match it.cause_value()? {
                    Cause::NotAvailableInPlmn => SliceRefusal::NotInNetwork,
                    Cause::NotAvailableInRegArea => SliceRefusal::NotInArea,
                    Cause::FailedOrRevokedAuth => SliceRefusal::NotAuthenticated,
                    Cause::MaxUesReached => SliceRefusal::TooManyPhones { back_off },
                    _ => return None,
                },
            })
        }));
    }
    slices
}

/// Writes up to 8 slices into an extended list, in parts with the same time to wait. Without any slice,
/// there is no element.
pub(super) fn refused_to_extended(
    refused: &[RefusedSlice],
) -> Result<Option<wire::ExtendedRejectedNssai>, EncodeError> {
    use wire::ExtendedRejectedSNssaiCause as Cause;

    const INVALID: EncodeError = EncodeError::Invalid("refused_slices");
    if refused.is_empty() {
        return Ok(None);
    }
    let back_off = |it: &RefusedSlice| match it.reason {
        SliceRefusal::TooManyPhones { back_off } => back_off,
        SliceRefusal::NotInNetwork | SliceRefusal::NotInArea | SliceRefusal::NotAuthenticated => {
            None
        }
    };
    let parts = refused.chunk_by(|one, next| back_off(one) == back_off(next));
    let parts = parts.map(|part| {
        let rejected = part.iter().map(|it| wire::ExtendedRejectedSNssai {
            cause: match it.reason {
                SliceRefusal::NotInNetwork => Cause::NotAvailableInPlmn,
                SliceRefusal::NotInArea => Cause::NotAvailableInRegArea,
                SliceRefusal::NotAuthenticated => Cause::FailedOrRevokedAuth,
                SliceRefusal::TooManyPhones { .. } => Cause::MaxUesReached,
            }
            .into(),
            s_nssai: slice_to_wire(it.slice).value.to_vec(),
        });
        let timer = part.first().and_then(back_off);
        let timer = timer.map(back_off_to_wire).transpose()?;
        let kind = u8::from(timer.is_some());
        let rejected = rejected.collect();
        Ok(wire::ExtendedRejectedNssaiPartialList::new(
            kind, timer, rejected,
        ))
    });
    let parts = parts.collect::<Result<Vec<_>, EncodeError>>()?;
    wire::ExtendedRejectedNssai::from_partial_lists(&parts)
        .map(Some)
        .map_err(|_| INVALID)
}

fn area_from_wire(area: &wire_id::Tai5gs) -> Option<Tai> {
    Some(Tai {
        plmn: plmn_from_wire(area.plmn())?,
        tac: Tac::new(area.tac()).ok()?,
    })
}

/// Reads the first 16 areas, as §9.11.3.9 asks of a phone.
pub(super) fn areas_from_wire(areas: &wire::TrackingAreaIdentityList) -> Option<Vec<Tai>> {
    let areas = areas.tais();
    if areas.is_empty() {
        return None;
    }
    areas.iter().map(area_from_wire).collect()
}

/// Writes 1 to 16 areas, in the shorter form if all are of one network.
pub(super) fn areas_to_wire(areas: &[Tai]) -> Result<wire::TrackingAreaIdentityList, EncodeError> {
    let invalid = EncodeError::Invalid("tracking_areas");
    let [first, ..] = areas else {
        return Err(invalid);
    };
    if areas.len() > MAX_TRACKING_AREAS {
        return Err(invalid);
    }
    let list = if areas.iter().all(|area| area.plmn == first.plmn) {
        let codes: Vec<_> = areas.iter().map(|area| area.tac.get()).collect();
        let plmn = plmn_to_wire(first.plmn).ok_or(invalid)?;
        wire::TrackingAreaIdentityList::from_plmn_tacs(&plmn, &codes)
    } else {
        let areas: Option<Vec<_>> = areas
            .iter()
            .map(|area| wire_id::Tai5gs::new(plmn_to_wire(area.plmn)?, area.tac.get()).ok())
            .collect();
        wire::TrackingAreaIdentityList::from_tais(&areas.ok_or(invalid)?)
    };
    list.map_err(|_| invalid)
}

pub(super) fn timer_from_wire(timer: &wire::T3512Value) -> Option<Timer> {
    Some(match timer.to_seconds() {
        Some(seconds) => Timer::Seconds(seconds),
        None if timer.value().is_some() => Timer::Deactivated,
        None => return None,
    })
}

pub(super) fn timer_to_wire(timer: Timer) -> Result<wire::T3512Value, EncodeError> {
    match timer {
        Timer::Deactivated => Ok(wire::T3512Value::deactivated()),
        // A receiver takes 0 for "deactivated".
        Timer::Seconds(0) => Err(EncodeError::Invalid("periodic_update_timer")),
        Timer::Seconds(seconds) => wire::T3512Value::from_seconds(seconds)
            .map_err(|_| EncodeError::Invalid("periodic_update_timer")),
    }
}

/// Reads T3346. A phone treats one that is zero or deactivated like none (TS 24.501 §5.5.1.2.5).
pub(super) fn wait_from_wire(timer: &wire::GprsTimer2) -> Option<NonZeroU16> {
    let seconds = u16::try_from(timer.to_seconds()?).ok()?;
    NonZeroU16::new(seconds)
}

pub(super) fn wait_to_wire(wait: NonZeroU16) -> Result<wire::GprsTimer2, EncodeError> {
    let seconds = wait.get().into();
    wire::GprsTimer2::from_seconds(seconds).map_err(|_| EncodeError::Invalid("wait"))
}
