//! What the AMF reports so that somebody can count and measure registrations.

use rusty_core_amf::Command;
use rusty_core_codec::nas::{
    GmmCause, RegistrationComplete, RegistrationKind, SecurityModeComplete,
};
use rusty_core_crypto::NasAlgorithm;

use crate::{Event, Sent, deregistration::OPERATOR, network::*};

const fn requested(network: &Network, kind: RegistrationKind, is_repeated: bool) -> Event {
    Event::RegistrationRequested {
        phone: network.id,
        kind,
        is_repeated,
    }
}

#[test]
fn a_phone_is_registered_once_it_is_accepted() {
    let mut network = Network::new();

    let asked = network.connect(request());
    let first = requested(&network, RegistrationKind::Initial, false);
    assert_eq!(asked.counted, [first]);
    let repeated = network.say(request());
    let again = requested(&network, RegistrationKind::Initial, true);
    assert_eq!(repeated.counted, [again]);

    let log = network.authenticate(&asked);
    assert_eq!(log.counted, []);
    assert_eq!(network.amf().registered_phones(), 0);
    let mut phone = phone(NasAlgorithm::Aes);
    phone.open(log.nas()).unwrap();
    let log = network.finish(&mut phone, SecurityModeComplete::default());
    let accepted = Event::RegistrationAccepted(network.id);
    assert_eq!(log.counted, [accepted, Event::RegisteredPhones(1)]);
    assert_eq!(network.amf().registered_phones(), 1);

    // The number did not change.
    let log = network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
    assert_eq!(log.counted, []);
}

/// One that is not served is still a request.
#[test]
fn a_request_says_what_it_is_for() {
    for kind in [
        RegistrationKind::MobilityUpdate,
        RegistrationKind::Emergency,
    ] {
        let mut network = Network::new();
        let mut request = request();
        request.kind = kind;
        let log = network.connect(request);
        assert_eq!(log.counted, [requested(&network, kind, false)]);
    }
}

#[test]
fn a_phone_counts_as_registered_until_it_has_to_leave() {
    let (mut network, mut phone) = Network::registered();
    let back = returning(&network);
    assert_eq!(network.disconnect().counted, []);
    assert_eq!(network.amf().registered_phones(), 1);

    // It is the same phone, also with a new connection.
    let log = network.connect_in(1, phone.protect_initial(back).unwrap());
    let first = requested(&network, RegistrationKind::Initial, false);
    assert_eq!(log.counted, [first]);

    network.disconnect();
    let (supi, cause) = (supi(), GmmCause::ServicesNotAllowed);
    let log = network.send(OPERATOR, Sent::Command(Command::Deregister { supi, cause }));
    assert_eq!(log.counted, [Event::RegisteredPhones(0)]);
}

#[test]
fn a_phone_that_is_rejected_is_not_registered_any_more() {
    let (mut network, mut phone) = Network::registered();
    let mut back = returning(&network);
    back.kind = RegistrationKind::MobilityUpdate;
    let log = network.uplink(phone.protect(&back.into()).unwrap());
    let request = requested(&network, RegistrationKind::MobilityUpdate, false);
    assert_eq!(log.counted, [request, Event::RegisteredPhones(0)]);
}
