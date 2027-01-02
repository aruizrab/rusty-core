//! Phones that leave the network, because they want to or have to.

use std::time::Duration;

use rusty_core_amf::{Amf, Command, Departure, Event, Failure, Message as Sent};
use rusty_core_codec::{
    nas::{
        self, AccessType, AuthenticationRequest, DeregistrationAccept, DeregistrationRequest,
        GmmCause, KeySet, MobileIdentity, NetworkDeregistrationAccept,
        NetworkDeregistrationRequest, RegistrationComplete, RegistrationReject, SecurityContext,
        SecurityModeComplete, Side,
    },
    ngap::{
        self, Cause, CauseNas, CauseRadioNetwork, NasNonDeliveryIndication, NasPdu,
        UeContextReleaseRequest,
    },
    sbi::{
        RecoveryTime, Response, nausf,
        nudm::{self, DeregisterAmf},
    },
};
use rusty_core_crypto::{NasAlgorithm, key::KAmf};
use rusty_core_node::NodeId;
use rusty_core_sim::Sim;

use crate::{
    data_sessions::{FIRST, SECOND, given_up, open, releases},
    handover::{NEW_RAN_ID, with_sessions},
    network::*,
    path_switch::{moved, says},
    recovery::{age, offer_new_keys, protected},
};

/// T3522.
const TIMER: Duration = Duration::from_secs(6);
/// A [`MOMENT`] before [`TIMER`].
const ALMOST: Duration = Duration::from_millis(5999);
const MOMENT: Duration = Duration::from_millis(1);
/// Longer than the AMF waits for anything.
const FOREVER: Duration = Duration::from_secs(120);
pub(crate) const OPERATOR: NodeId = NodeId::new(9, 0);
const CAUSE: GmmCause = GmmCause::ServicesNotAllowed;
const LEFT: Cause = Cause::Nas(CauseNas::Deregister);
const UNSPECIFIED: Cause = Cause::Nas(CauseNas::Unspecified);

fn remove(network: &mut Network) -> Log {
    let supi = supi();
    let cause = CAUSE;
    let command = Command::Deregister { supi, cause };
    network.send(OPERATOR, Sent::Command(command))
}

/// What a registered phone says to leave.
pub(crate) fn wish(network: &Network, switch_off: bool) -> DeregistrationRequest {
    let guti = network.amf().registration(supi()).unwrap().guti;
    DeregistrationRequest {
        switch_off,
        access: AccessType::ThreeGpp,
        key_set: KeySet::native(0),
        identity: MobileIdentity::Guti(guti),
    }
}

fn gone(departure: Departure) -> Event {
    let supi = supi();
    Event::Deregistered { supi, departure }
}

/// Whether the UDM was told, and nothing else, that this AMF does not serve the phone any
/// more.
fn assert_udm_knows(log: &Log) {
    let [nudm::Message::DeregisterAmf(request)] = &log.udm[..] else {
        panic!("unexpected {:?}", log.udm);
    };
    let supi = supi();
    let guami = "999-70-010041".parse().unwrap();
    assert_eq!(
        request.operation,
        DeregisterAmf {
            supi,
            guami,
            recovery_time: RecoveryTime::ZERO
        }
    );
}

fn answers(log: &Log, phone: &mut SecurityContext) -> Vec<nas::Message> {
    let nas = log.n2.iter().filter_map(|message| match message {
        ngap::Message::DownlinkNasTransport(message) => Some(&message.nas),
        _ => None,
    });
    nas.map(|NasPdu(octets)| phone.open(octets).unwrap())
        .collect()
}

/// Whether the phone, which left, can come back with its keys.
fn can_come_back(
    network: &mut Network,
    phone: &mut SecurityContext,
    request: &nas::RegistrationRequest,
) -> bool {
    let log = network.connect_in(1, phone.protect_initial(request.clone()).unwrap());
    is_recognized(&log)
}

fn demand() -> nas::Message {
    NetworkDeregistrationRequest {
        register_again: false,
        access: AccessType::ThreeGpp,
        cause: Some(CAUSE),
        wait: None,
    }
    .into()
}

/// TS 23.502 §4.2.2.3.2 and TS 24.501 §5.5.2.2.2.
#[test]
fn lets_a_phone_go() {
    for (switch_off, departure, said) in [
        (false, Departure::Wanted, vec![DeregistrationAccept.into()]),
        (true, Departure::SwitchedOff, vec![]),
    ] {
        let (mut network, mut phone) = Network::registered();
        open(&mut network, &mut phone, 5, FIRST);
        open(&mut network, &mut phone, 6, SECOND);
        let back = returning(&network);
        let request = wish(&network, switch_off);

        let log = network.uplink(protected(&mut phone, request));

        assert_eq!(
            log.reported,
            [gone(departure), given_up(5), given_up(6)],
            "in this order"
        );
        assert_eq!(releases(&log.smf), (vec![FIRST, SECOND], &[][..]));
        assert_udm_knows(&log);
        assert_eq!(answers(&log, &mut phone), said);
        assert_eq!(log.release_cause(), LEFT);
        assert_eq!(log.n2.len(), said.len() + 1);
        network.assert_released();
        network.wait(FOREVER).assert_silent();
        // Its keys are still good (TS 33.501 §6.8.1.1.1).
        assert!(can_come_back(&mut network, &mut phone, &back));
    }
}

#[test]
fn a_phone_can_connect_to_leave() {
    for (switch_off, departure) in [(false, Departure::Wanted), (true, Departure::SwitchedOff)] {
        let (mut network, mut phone) = Network::registered();
        let back = returning(&network);
        let request = wish(&network, switch_off);
        network.leave();

        let request = phone.protect_initial(request).unwrap();
        let log = network.connect_in(1, request);

        assert_eq!(log.reported.last(), Some(&gone(departure)));
        assert_udm_knows(&log);
        assert_eq!(answers(&log, &mut phone).len(), usize::from(!switch_off));
        assert_eq!(log.release_cause(), LEFT);
        network.assert_released();
        assert!(can_come_back(&mut network, &mut phone, &back));
    }
}

/// The AMF does not have to believe a request that it cannot check (TS 24.501 §4.4.4.3).
#[test]
fn nobody_can_make_another_phone_leave() {
    let (mut network, mut phone) = Network::registered();
    let genuine = wish(&network, true);
    let suci = DeregistrationRequest {
        identity: suci(),
        ..genuine.clone()
    };
    let elsewhere = DeregistrationRequest {
        access: AccessType::NonThreeGpp,
        ..genuine.clone()
    };
    let wrong_keys = KAmf::from_bytes([0; 32]);
    let mut stranger = SecurityContext::new(Side::Phone, &wrong_keys, NasAlgorithm::Aes);
    let forged = [
        encoded(genuine.clone()),
        encoded(suci),
        stranger.protect_initial(genuine.clone()).unwrap(),
        phone.protect_initial(elsewhere.clone()).unwrap(),
    ];
    let first = network.id;
    for octets in forged {
        let log = network.connect_in(1, octets);
        assert_eq!(log.reported.last(), Some(&Event::UnexpectedNas(network.id)));
        assert_eq!(log.n2.len(), 1);
        assert_eq!(log.release_cause(), UNSPECIFIED);
        assert_eq!(log.udm, []);
        network.leave();
    }
    network.id = first;
    // On its own connection, only an authentic request counts.
    let log = network.say(genuine.clone());
    log.assert_silent();
    assert!(!log.reported.contains(&gone(Departure::SwitchedOff)));
    let log = network.uplink(protected(&mut phone, elsewhere));
    log.assert_silent();
    assert_eq!(log.reported, [Event::UnexpectedNas(first)]);
    assert!(network.amf().registration(supi()).is_some());

    let log = network.uplink(protected(&mut phone, genuine));
    assert_eq!(log.reported, [gone(Departure::SwitchedOff)]);
}

/// It leaves both accesses, or the one that it is on.
#[test]
fn a_phone_can_leave_all_accesses() {
    let (mut network, mut phone) = Network::registered();
    let request = DeregistrationRequest {
        access: AccessType::Both,
        ..wish(&network, false)
    };
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(log.reported, [gone(Departure::Wanted)]);
}

/// The phone was never registered, so it is only not registered.
#[test]
fn a_registration_ends_when_the_phone_leaves() {
    let request = DeregistrationRequest {
        switch_off: false,
        access: AccessType::ThreeGpp,
        key_set: None,
        identity: suci(),
    };
    let failed = |network: &Network| Event::NotRegistered {
        phone: network.id,
        reason: Failure::Left,
    };

    // Before there are keys, it can only say so in clear (TS 24.501 §4.4.4.3).
    let mut network = Network::new();
    let asked = network.connect(self::request());
    network.give_challenge(&asked);
    let log = network.say(request.clone());
    assert_eq!(log.reported, [failed(&network)]);
    // The AUSF does not wait for the answer.
    assert!(matches!(log.ausf[..], [nausf::Message::Confirm(_)]));
    assert_eq!(log.plain(), DeregistrationAccept.into());
    assert_eq!(log.release_cause(), LEFT);
    assert_eq!(log.udm, []);
    network.assert_released();

    // While the UDM is asked.
    let (mut network, mut phone) = Network::secured();
    let asked = network.uplink(protected(&mut phone, SecurityModeComplete::default()));
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(log.reported, [failed(&network)]);
    assert_udm_knows(&log);
    let accept = [DeregistrationAccept.into()];
    assert_eq!(answers(&log, &mut phone), accept);
    // The answer comes too late.
    let late = network.answer_registration(&asked, Ok(()));
    late.assert_silent();
    network.assert_released();
}

/// It was accepted, which counts, although it did not say that it knows (TS 24.501
/// §5.5.1.2.8 h).
#[test]
fn an_accepted_phone_can_leave_at_once() {
    let (mut network, mut phone) = Network::secured();
    let log = network.finish(&mut phone, SecurityModeComplete::default());
    let guti = open_accept(&mut phone, &log).guti.unwrap();
    let request = DeregistrationRequest {
        switch_off: false,
        access: AccessType::ThreeGpp,
        key_set: KeySet::native(0),
        identity: MobileIdentity::Guti(guti),
    };
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(log.reported, [gone(Departure::Wanted)]);
    assert_udm_knows(&log);
    network.assert_released();
    network.wait(FOREVER).assert_silent();
}

/// A phone that is authenticated again, and leaves instead (TS 24.501 §5.4.2.7 c).
#[test]
fn a_phone_can_leave_while_it_gets_new_keys() {
    let (mut network, mut phone) = Network::registered();
    age(&mut network, &mut phone, (1 << 24) - 1000);
    let request = wish(&network, false);
    let asked = network.uplink(protected(&mut phone, RegistrationComplete));
    let log = network.give_challenge(&asked);
    let question = phone.open(log.nas());
    assert!(matches!(
        question,
        Ok(nas::Message::AuthenticationRequest(
            AuthenticationRequest { .. }
        ))
    ));
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(log.reported, [gone(Departure::Wanted)]);
    assert!(matches!(log.ausf[..], [nausf::Message::Confirm(_)]));
    network.assert_released();
}

/// TS 23.502 §4.2.2.3.3 and TS 24.501 §5.5.2.3.
#[test]
fn makes_a_phone_leave() {
    let (mut network, mut phone) = Network::registered();
    open(&mut network, &mut phone, 5, FIRST);
    let back = returning(&network);

    let log = remove(&mut network);

    assert_eq!(log.reported, [gone(Departure::Removed(CAUSE)), given_up(5)]);
    assert_eq!(releases(&log.smf), (vec![FIRST], &[][..]));
    assert_udm_knows(&log);
    assert_eq!(answers(&log, &mut phone), [demand()]);
    assert_eq!(log.n2.len(), 1, "the phone has to answer first");
    assert_eq!(network.amf().registration(supi()), None);
    let nothing = [Event::NothingToDeregister(supi())];
    assert_eq!(remove(&mut network).reported, nothing);

    let log = network.uplink(protected(&mut phone, NetworkDeregistrationAccept));
    assert_eq!(log.reported, []);
    assert_eq!(log.n2.len(), 1);
    assert_eq!(log.release_cause(), LEFT);
    network.assert_released();
    network.wait(FOREVER).assert_silent();
    // The phone has forgotten its keys too.
    assert!(!can_come_back(&mut network, &mut phone, &back));
}

/// TS 24.501 §5.5.2.3.5 a.
#[test]
fn tells_a_silent_phone_four_more_times_to_leave() {
    let (mut network, mut phone) = Network::registered();
    let back = returning(&network);
    remove(&mut network);
    for _ in 0..4 {
        network.wait(ALMOST).assert_silent();
        let log = network.wait(MOMENT);
        assert_eq!(answers(&log, &mut phone), [demand()]);
        assert_eq!(log.n2.len(), 1);
    }
    let log = network.wait(TIMER);
    assert_eq!(log.reported, [Event::PhoneSilent(network.id)]);
    assert_eq!(log.n2.len(), 1);
    assert_eq!(log.release_cause(), UNSPECIFIED);
    network.assert_released();
    network.wait(FOREVER).assert_silent();
    // It may have heard nothing, and still have its keys.
    assert!(can_come_back(&mut network, &mut phone, &back));
}

/// TS 24.501 §5.5.2.3.5 b.
#[test]
fn a_phone_is_gone_although_its_connection_breaks_before_it_answers() {
    let (mut network, _) = Network::registered();
    remove(&mut network);
    let log = network.n2(UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: None,
        cause: Some(Cause::RadioNetwork(
            CauseRadioNetwork::RadioConnectionWithUeLost,
        )),
    });
    assert!(matches!(
        log.n2[..],
        [ngap::Message::UeContextReleaseCommand(_)]
    ));
    network.assert_released();
}

/// There is no paging, so the phone learns it later.
#[test]
fn a_phone_without_a_connection_is_only_not_registered_any_more() {
    let (mut network, mut phone) = Network::registered();
    open(&mut network, &mut phone, 5, FIRST);
    let back = returning(&network);
    network.leave();
    let log = remove(&mut network);
    let events = [gone(Departure::Removed(CAUSE)), given_up(5)];
    assert_eq!(log.reported, events);
    assert_eq!(releases(&log.smf), (vec![FIRST], &[][..]));
    assert_udm_knows(&log);
    assert_eq!(log.n2, []);
    let log = remove(&mut network);
    assert_eq!(log.reported, [Event::NothingToDeregister(supi())]);
    log.assert_silent();
    assert!(can_come_back(&mut network, &mut phone, &back));
    // It is not registered until it is accepted, so this ends all.
    assert_udm_knows(&network.disconnect());
}

#[test]
fn nobody_unknown_can_be_removed() {
    let log = remove(&mut Network::new());
    assert_eq!(log.reported, [Event::NothingToDeregister(supi())]);
    log.assert_silent();
}

/// A phone that is about to be registered may not.
#[test]
fn a_phone_that_registers_is_rejected() {
    let (mut network, mut phone) = Network::secured();
    let asked = network.uplink(protected(&mut phone, SecurityModeComplete::default()));
    let log = remove(&mut network);
    let reject = RegistrationReject::new(CAUSE);
    assert_eq!(answers(&log, &mut phone), [reject.clone().into()]);
    assert_eq!(log.failure(), Failure::Rejected(CAUSE));
    assert_udm_knows(&log);
    network.answer_registration(&asked, Ok(())).assert_silent();
    network.assert_released();

    // One that was registered already.
    let (mut network, mut phone) = Network::registered();
    let back = returning(&network);
    network.leave();
    assert!(can_come_back(&mut network, &mut phone, &back));
    let log = remove(&mut network);
    assert_eq!(log.reported[0], gone(Departure::Removed(CAUSE)));
    assert_eq!(log.failure(), Failure::Rejected(CAUSE));
    assert_eq!(answers(&log, &mut phone), [reject.into()]);
    assert_udm_knows(&log);
    network.assert_released();
}

/// The phone may know already that it was accepted, so it is too late for a rejection.
#[test]
fn an_accepted_phone_has_to_leave_like_a_registered_one() {
    let (mut network, mut phone) = Network::secured();
    let log = network.finish(&mut phone, SecurityModeComplete::default());
    open_accept(&mut phone, &log);
    let log = remove(&mut network);
    assert_eq!(log.reported, [gone(Departure::Removed(CAUSE))]);
    assert_udm_knows(&log);
    assert_eq!(answers(&log, &mut phone), [demand()]);
    // This was on its way.
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    log.assert_silent();
    let log = network.uplink(protected(&mut phone, NetworkDeregistrationAccept));
    assert_eq!(log.release_cause(), LEFT);
    network.assert_released();
}

/// It takes the old keys for wrong already (TS 24.501 §5.4.2.3).
#[test]
fn a_phone_that_changes_its_keys_is_only_disconnected() {
    let (mut network, mut old) = Network::registered();
    age(&mut network, &mut old, (1 << 24) - 1000);
    let asked = network.uplink(protected(&mut old, RegistrationComplete));
    // While it is authenticated, the old keys are still good.
    let mut other = Network {
        sim: copy(&network.sim),
        smfs: network.smfs.clone(),
        ..network
    };
    let mut phone: SecurityContext =
        serde_json::from_value(serde_json::to_value(&old).unwrap()).unwrap();
    other.give_challenge(&asked);
    let log = remove(&mut other);
    assert!(matches!(log.ausf[..], [nausf::Message::Confirm(_)]));
    let NasPdu(octets) = match &log.n2[..] {
        [ngap::Message::DownlinkNasTransport(message)] => &message.nas,
        unexpected => panic!("unexpected {unexpected:?}"),
    };
    assert_eq!(phone.open(octets), Ok(demand()));

    offer_new_keys(&mut network, &mut old, &asked);
    let log = remove(&mut network);
    assert_eq!(log.reported, [gone(Departure::Removed(CAUSE))]);
    assert_udm_knows(&log);
    assert_eq!(log.n2.len(), 1);
    assert_eq!(log.release_cause(), LEFT);
    network.assert_released();
}

/// TS 24.501 §5.5.2.3.5 c and d: what the phone wants goes on.
#[test]
fn both_sides_can_end_the_registration_at_once() {
    for switch_off in [false, true] {
        let (mut network, mut phone) = Network::registered();
        let request = wish(&network, switch_off);
        let log = remove(&mut network);
        assert_udm_knows(&log);
        let log = network.uplink(protected(&mut phone, request));
        assert_eq!(log.reported, [], "it was gone already");
        assert_eq!(log.udm, []);
        assert_eq!(log.n2.len(), 1 + usize::from(!switch_off));
        assert_eq!(log.release_cause(), LEFT);
        network.assert_released();
    }

    let (mut network, mut phone) = Network::registered();
    let back = returning(&network);
    remove(&mut network);
    let log = network.uplink(protected(&mut phone, back));
    assert!(matches!(log.udm[..], [nudm::Message::RegisterAmf(_)]));
    let asked = network.answer_registration(&log, Ok(()));
    let log = network.answer_access_data(&asked);
    phone.open(log.nas()).unwrap();
    network.uplink(protected(&mut phone, RegistrationComplete));
    assert!(network.amf().registration(supi()).is_some());
}

/// The UDM went by a registration that failed (TS 23.502 §4.2.2.2.2, step 14a).
#[test]
fn the_udm_learns_that_a_phone_was_not_accepted() {
    // The UDM does not know the subscriber, or cannot tell its slices.
    for (error, knows) in [
        (nudm::Error::UserNotFound, false),
        (nudm::Error::SystemFailure, true),
    ] {
        let (mut network, mut phone) = Network::secured();
        let complete = protected(&mut phone, SecurityModeComplete::default());
        let asked = network.uplink(complete);
        network.answer_registration(&asked, Err(error));
        let udm = network.disconnect().udm;
        assert_eq!(udm.len(), usize::from(knows), "{udm:?}");
    }

    // No slice, or no answer.
    for silent in [false, true] {
        let (mut network, mut phone) = Network::secured();
        let complete = protected(&mut phone, SecurityModeComplete::default());
        let asked = network.uplink(complete);
        let asked = network.answer_registration(&asked, Ok(()));
        if silent {
            network.wait(Duration::from_secs(12));
        } else {
            let error = Err(nudm::Error::DataNotFound);
            network.answer_access_data_with(&asked, error);
        }
        assert_udm_knows(&network.disconnect());
    }

    // A phone that stays registered without a connection.
    let (mut network, _) = Network::registered();
    assert_eq!(network.disconnect().udm, []);
}

/// Whatever the UDM answers, the AMF is done.
#[test]
fn does_not_wait_for_the_udm() {
    for result in [Ok(()), Err(nudm::Error::InvalidGuami)] {
        let (mut network, _) = Network::registered();
        let log = remove(&mut network);
        let [nudm::Message::DeregisterAmf(request)] = &log.udm[..] else {
            panic!("unexpected {:?}", log.udm);
        };
        let id = request.id;
        let answer = nudm::Message::DeregisterAmfResponse(Response {
            overload: None,
            id,
            result,
        });
        let log = network.send(UDM, Sent::Nudm(answer));
        log.assert_silent();
        assert_eq!(log.reported, []);
    }
}

fn copy(sim: &Sim<Amf>) -> Sim<Amf> {
    serde_json::from_str(&serde_json::to_string(sim).unwrap()).unwrap()
}

#[test]
fn a_saved_amf_still_makes_the_phone_leave() {
    let (mut network, mut phone) = Network::registered();
    remove(&mut network);
    let restored = copy(&network.sim);
    assert_eq!(restored.node(AMF).unwrap(), network.amf());
    network.sim = restored;
    let log = network.wait(TIMER);
    // The first one got lost.
    assert_eq!(answers(&log, &mut phone), [demand()]);
    network.uplink(protected(&mut phone, NetworkDeregistrationAccept));
    network.assert_released();
}

/// Phones that come and go leave nothing behind but the keys of the last visit.
#[test]
fn phones_that_come_and_go_do_not_add_up() {
    let mut states = Vec::new();
    let (mut network, mut phone) = Network::registered();
    for round in 0..20 {
        open(&mut network, &mut phone, 5, FIRST);
        let back = nas::RegistrationRequest {
            requested_slices: None,
            ..returning(&network)
        };
        let request = wish(&network, round % 2 == 0);
        network.uplink(protected(&mut phone, request));
        network.assert_released();
        // The SMF answers.
        network.wait(Duration::from_secs(2));
        let mut saved = serde_json::to_value(network.amf()).unwrap();
        // The questions of the last minute.
        saved["sessions"]["created"].take();
        let mut saved = saved.to_string();
        // Without the counters and the random temporary identity.
        saved.retain(|character| !character.is_ascii_hexdigit());
        states.push(saved);

        let asked = network.connect_in(1, phone.protect_initial(back).unwrap());
        let asked = network.answer_registration(&asked, Ok(()));
        let log = network.answer_access_data(&asked);
        open_accept(&mut phone, &log);
        network.uplink(protected(&mut phone, RegistrationComplete));
    }
    states.dedup();
    assert_eq!(states.len(), 1);
}

/// The request misses a phone that goes to another gNB over Xn at that moment. It hears of it there,
/// at once if the old gNB says that it missed the phone, and otherwise when T3522 runs out.
#[test]
fn a_phone_that_moves_meanwhile_is_told_to_leave_at_its_new_gnb() {
    for is_reported in [true, false] {
        let (mut network, mut phone) = with_sessions();
        let log = remove(&mut network);
        let lost = log.n2.iter().find_map(|message| match message {
            ngap::Message::DownlinkNasTransport(message) => Some(message.nas.clone()),
            _ => None,
        });
        if is_reported {
            let cause = CauseRadioNetwork::NgIntraSystemHandoverTriggered;
            let told = NasNonDeliveryIndication {
                amf_ue_id: network.id,
                ran_ue_id: network.ran_id(),
                nas: lost,
                cause: Some(Cause::RadioNetwork(cause)),
            };
            network.n2(told).assert_silent();
        }
        let request = moved(&network, &[5, 6], &[]);
        let mut log = network.n2_from(OTHER_GNB, request.clone());
        if !is_reported {
            assert_eq!(log.n2, []);
            log = network.wait(TIMER);
        }
        let [ngap::Message::DownlinkNasTransport(told)] = &log.n2[..] else {
            panic!("unexpected {:?}", log.n2);
        };
        assert_eq!(told.ran_ue_id, NEW_RAN_ID);
        assert_eq!(answers(&log, &mut phone), [demand()]);

        let accept = says(&network, &mut phone, NetworkDeregistrationAccept);
        let log = network.n2_from(OTHER_GNB, accept);
        assert_eq!(log.release_cause(), LEFT);
        // From then on, the gNB only has to let it go, and knows that.
        let log = network.n2_from(OTHER_GNB, request);
        assert_eq!(
            (&log.n2[..], &log.reported[..]),
            (&[][..], &[Event::Ignored][..])
        );
    }
}
