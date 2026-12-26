//! What strangers can make the AMF remember.

use std::time::Duration;

use rusty_core_amf::Limits;
use rusty_core_codec::nas::{AccessType, DeregistrationRequest, ServiceRequest, ServiceType};
use rusty_core_codec::ngap::{CauseMisc, InitialUeMessage, NgSetupFailure, TimeToWait};
use rusty_core_node::NodeId;

use super::*;

const LIMITS: Limits = Limits {
    gnbs: 3,
    new_phones: 15,
    new_phones_at_gnb: 10,
};
const OVERLOAD: Cause = Cause::Misc(CauseMisc::ControlProcessingOverload);

fn limited() -> Network {
    Network::with_limits(NasAlgorithm::Aes, Some(LIMITS))
}

/// A stranger connects with this number.
fn stranger(network: &mut Network, gnb: NodeId, number: u32) -> Log {
    let message = InitialUeMessage {
        ran_ue_id: RanUeNgapId(1000 + number),
        ..first_message(1, encoded(request()))
    };
    network.n2_from(gnb, message)
}

/// Fails unless the gNB was told to forget the phone, and nothing else happened.
fn assert_turned_away(log: &Log, gnb: NodeId) {
    assert_eq!(log.release_cause(), OVERLOAD);
    assert_eq!(log.n2.len(), 1);
    assert_eq!(log.ausf, []);
    assert_eq!(log.reported, [Event::PhoneTurnedAway(gnb)]);
}

fn size(network: &Network) -> usize {
    serde_json::to_vec(network.amf()).unwrap().len()
}

#[test]
fn strangers_cannot_fill_the_memory() {
    let mut network = limited();
    for (gnb, room) in [(GNB, 10), (OTHER_GNB, 5)] {
        for number in 0..room {
            let log = stranger(&mut network, gnb, number);
            assert_eq!(log.ausf.len(), 1, "{number}");
        }
        let full = size(&network);
        for number in room..1000 {
            assert_turned_away(&stranger(&mut network, gnb, number), gnb);
        }
        // Only numbers that count up can be longer.
        assert!(size(&network) <= full + 10);
    }
    assert_eq!(network.amf().connected_phones(), LIMITS.new_phones);

    // Whoever has gone makes room, at the latest when the AMF gives up.
    network.wait(Duration::from_mins(2));
    assert_eq!(network.amf().connected_phones(), 0);
    assert_eq!(stranger(&mut network, GNB, 0).ausf.len(), 1);
}

#[test]
fn registered_phones_are_served_while_strangers_flood_the_core() {
    let (mut network, mut phone) = limited().register();
    // It does not count any more.
    for number in 0..10 {
        assert_eq!(stranger(&mut network, GNB, number).ausf.len(), 1);
    }
    assert_turned_away(&stranger(&mut network, GNB, 10), GNB);

    // It is still heard, and can come back.
    let message = GmmStatus {
        cause: GmmCause::ProtocolErrorUnspecified,
    };
    let log = network.uplink(phone.protect(&message.into()).unwrap());
    assert!(
        !log.reported
            .iter()
            .any(|it| matches!(it, Event::UnreadableNas { .. }))
    );
    let guti = network.amf().registration(supi()).unwrap().guti;
    let first = network.id;
    network.disconnect();
    let again = RegistrationRequest {
        key_set: KeySet::native(0),
        identity: MobileIdentity::Guti(guti),
        ..request()
    };
    let octets = phone.protect_initial(again).unwrap();
    let copy = InitialUeMessage {
        ran_ue_id: RanUeNgapId(500),
        ..first_message(1, octets.clone())
    };
    let back = InitialUeMessage {
        ran_ue_id: RanUeNgapId(501),
        ..first_message(1, octets)
    };
    let log = network.n2(back);
    assert!(
        log.reported
            .iter()
            .any(|it| matches!(it, Event::Recognized(id) if *id != first))
    );
    // Who only repeats what the phone sent is a stranger.
    assert_turned_away(&network.n2(copy), GNB);
}

#[test]
fn long_messages_of_strangers_are_not_kept() {
    let mut network = limited();
    let oversized = || {
        let mut octets = encoded(request());
        octets.resize(5000, 0);
        octets
    };
    network.connect(request());
    let before = size(&network);
    let log = network.uplink(oversized());
    log.assert_silent();
    assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
    assert_eq!(size(&network), before);

    let message = InitialUeMessage {
        ran_ue_id: RanUeNgapId(1000),
        ..first_message(1, oversized())
    };
    assert_turned_away(&network.n2(message), GNB);

    // A phone that proved who it is may send more. This message is too long for its content.
    let (mut network, _) = limited().register();
    let log = network.uplink(oversized());
    assert_ne!(log.reported, [Event::UnexpectedNas(network.id)]);
}

#[test]
fn the_number_of_gnbs_has_a_limit() {
    let mut network = limited();
    let [third, fourth] = [2, 3].map(|number| NodeId::new(GNB.group(), number));
    network.n2_from(third, setup(3, "999-70"));
    assert!(network.amf().gnb(third).is_some());
    let log = network.n2_from(fourth, setup(4, "999-70"));
    let failure = NgSetupFailure {
        cause: Some(OVERLOAD),
        time_to_wait: Some(TimeToWait::Seconds60),
        diagnostics: None,
    };
    assert_eq!(log.n2, [failure.into()]);
    assert!(network.amf().gnb(fourth).is_none());

    network.send(third, Sent::N2Lost);
    network.n2_from(fourth, setup(4, "999-70"));
    assert!(network.amf().gnb(fourth).is_some());
}

/// Each message is genuine, but only the latest connection can be the one of the phone.
#[test]
fn a_known_phone_cannot_fill_the_memory_either() {
    for strangers in [0, 10] {
        let (mut network, mut phone) = limited().register();
        let guti = network.amf().registration(supi()).unwrap().guti;
        for number in 0..strangers {
            stranger(&mut network, GNB, number);
        }
        let mut largest = 0;
        for number in 0..1000 {
            let again = RegistrationRequest {
                key_set: KeySet::native(0),
                identity: MobileIdentity::Guti(guti),
                ..request()
            };
            let log = network.n2(InitialUeMessage {
                ran_ue_id: RanUeNgapId(5000 + number),
                ..first_message(1, phone.protect_initial(again).unwrap())
            });
            let is_recognized = |event: &Event| matches!(event, Event::Recognized(_));
            assert!(log.reported.iter().any(is_recognized), "{number}");
            largest = largest.max(network.amf().connected_phones());
        }
        assert!(largest <= 12, "{strangers} {largest}");
    }
}

/// The AMF does not check this one, because it is about something that the AMF does not have.
/// So it could come again and again.
#[test]
fn a_request_to_leave_another_access_does_not_get_past_the_limit() {
    let (mut network, mut phone) = limited().register();
    let guti = network.amf().registration(supi()).unwrap().guti;
    network.disconnect();
    for number in 0..10 {
        stranger(&mut network, GNB, number);
    }
    let request = DeregistrationRequest {
        switch_off: false,
        access: AccessType::NonThreeGpp,
        key_set: KeySet::native(0),
        identity: MobileIdentity::Guti(guti),
    };
    let octets = phone.protect_initial(request).unwrap();
    for number in 0..3 {
        let log = network.n2(InitialUeMessage {
            ran_ue_id: RanUeNgapId(5000 + number),
            ..first_message(1, octets.clone())
        });
        assert_turned_away(&log, GNB);
    }
}

/// The same without a temporary identity, so that the AUSF has to say who it is.
#[test]
fn a_phone_that_registers_from_the_start_cannot_fill_the_memory_either() {
    let mut network = limited();
    let mut largest = 0;
    for _ in 0..50 {
        let asked = network.connect(request());
        network.authenticate(&asked);
        largest = largest.max(network.amf().connected_phones());
    }
    assert!(largest <= 12, "{largest}");
}

#[test]
fn a_phone_that_lost_its_keys_counts_again() {
    let limits = Limits {
        new_phones_at_gnb: 1,
        ..LIMITS
    };
    for is_accepted in [true, false] {
        let network = Network::with_limits(NasAlgorithm::Aes, Some(limits));
        let (mut network, mut phone) = network.secure();
        let complete = SecurityModeComplete::default();
        let asked = network.uplink(phone.protect(&complete.into()).unwrap());
        let result = is_accepted.then_some(()).ok_or(nudm::Error::UserNotFound);
        network.answer_registration(&asked, result);
        let log = stranger(&mut network, GNB, 0);
        let is_turned_away = log.reported == [Event::PhoneTurnedAway(GNB)];
        assert_eq!(is_turned_away, !is_accepted);
    }
}

#[test]
fn a_registered_phone_can_ask_for_a_service_or_leave_in_a_flood() {
    for leaves in [false, true] {
        let (mut network, mut phone) = limited().register();
        let guti = network.amf().registration(supi()).unwrap().guti;
        network.disconnect();
        for number in 0..10 {
            stranger(&mut network, GNB, number);
        }
        assert_turned_away(&stranger(&mut network, GNB, 10), GNB);

        let key_set = KeySet::native(0);
        let octets = if leaves {
            phone.protect_initial(DeregistrationRequest {
                switch_off: false,
                access: AccessType::ThreeGpp,
                key_set,
                identity: MobileIdentity::Guti(guti),
            })
        } else {
            phone.protect_initial(ServiceRequest {
                key_set,
                kind: ServiceType::Signalling,
                identity: guti.s_tmsi(),
                uplink_data: None,
                sessions: None,
                container: None,
            })
        };
        let log = network.n2(InitialUeMessage {
            ran_ue_id: RanUeNgapId(5000),
            ..first_message(1, octets.unwrap())
        });
        let is_recognized = |event: &Event| matches!(event, Event::Recognized(_));
        assert!(log.reported.iter().any(is_recognized), "{leaves}");
        assert_eq!(network.amf().registration(supi()).is_none(), leaves);

        // It does not take the place of a stranger.
        network.wait(Duration::from_mins(2));
        for number in 0..10 {
            assert_eq!(stranger(&mut network, GNB, number).ausf.len(), 1);
        }
    }
}
