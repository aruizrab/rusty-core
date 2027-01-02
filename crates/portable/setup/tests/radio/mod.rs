//! A radio of our own with one phone, for a core that is outside of its scheduler.

use std::net::Ipv4Addr;

use rusty_core_codec::ngap::{NodeName, TunnelAddress};
use rusty_core_codec::session::Protected;
use rusty_core_crypto::Profile;
use rusty_core_gnb::{self as gnb, Gnb};
use rusty_core_node::{NodeId, Time};
use rusty_core_scenario::{Configuration, KeyFile};
use rusty_core_setup::{AMF, AnyNode, Between, UPF};
use rusty_core_sim::Sim;
use rusty_core_types::{PduSessionId, Supi, collections::BTreeMap};
use rusty_core_ue::{self as ue, Command, ConcealmentKey, Phone};

pub(crate) const GNB: NodeId = NodeId::new(100, 1);
pub(crate) const PHONE: NodeId = NodeId::new(200, 1);

/// The gNB, which has not started, and a phone that waits for commands. The phone conceals its
/// identity if the core has a key for that. Messages to the AMF and
/// the UPF leave through [`Sim::take_outbound`].
pub(crate) fn radio(
    configuration: &Configuration,
    keys: &KeyFile,
    supi: &str,
    n3_address: Ipv4Addr,
) -> Sim<AnyNode, Between> {
    let mut radio = Sim::with_hook(2, Between::default());
    radio.open_group(AMF.group());
    radio.open_group(UPF.group());
    let gnb = Gnb::new(gnb::Config {
        rest_after: None,
        enforces_rates: false,
        protects: Protected {
            integrity: true,
            ciphering: true,
        },
        amf: AMF,
        amf_address: TunnelAddress::V4(Ipv4Addr::LOCALHOST),
        cell: gnb::Cell {
            pci: 0,
            arfcn: 632_628,
        },
        name: NodeName::try_from("gnb-1").unwrap(),
        id: "000001/24".parse().unwrap(),
        plmn: configuration.plmn,
        tracking_area: "000001".parse().unwrap(),
        slices: configuration.slices.clone(),
        n3_address,
        upfs: BTreeMap::from([(configuration.n3_address, UPF)]),
        inactivity_timer: None,
        most_phones: None,
        capacity: gnb::Capacity::default(),
        neighbors: rusty_core_types::collections::BTreeMap::new(),
    });
    radio
        .insert(GNB, AnyNode::Gnb(Box::new(gnb.unwrap())), Time::ZERO)
        .unwrap();
    add_phone(
        &mut radio,
        PHONE,
        configuration,
        keys,
        supi.parse().unwrap(),
    );
    radio
}

/// Adds a phone at the gNB that waits for commands.
pub(crate) fn add_phone(
    radio: &mut Sim<AnyNode, Between>,
    id: NodeId,
    configuration: &Configuration,
    keys: &KeyFile,
    supi: Supi,
) {
    let concealment_key = keys.home_network.first_key_value().map(|(id, key)| {
        let public_key = key.private_key.public_key(Profile::B).unwrap();
        ConcealmentKey::new(*id, public_key).unwrap()
    });
    let phone = Phone::new(ue::Config {
        gnb: GNB,
        supi,
        network: configuration.plmn,
        device: "imeisv-0099970000000101".parse().unwrap(),
        k: keys.subscribers[&supi].k.clone(),
        opc: keys.subscribers[&supi].opc.clone(),
        concealment_key,
        slices: vec![],
        knows_full_slices: false,
        movement: None,
        enforces_rates: false,
        traffic: None,
        habits: None,
    });
    let phone = AnyNode::Phone(Box::new(phone.unwrap()));
    radio.insert(id, phone, Time::ZERO).unwrap();
}

pub(crate) fn phone(radio: &Sim<AnyNode, Between>) -> &Phone {
    match radio.node(PHONE) {
        Some(AnyNode::Phone(phone)) => phone,
        other => panic!("{other:?}"),
    }
}

/// Makes the phone do something.
pub(crate) fn tell(radio: &mut Sim<AnyNode, Between>, command: Command) {
    radio.send(PHONE, PHONE, command.into(), &mut ());
}

pub(crate) fn open_session() -> Command {
    Command::OpenSession {
        session: PduSessionId::new(1).unwrap(),
        session_type: rusty_core_codec::session::SessionType::Ipv4,
        dnn: Some("internet".parse().unwrap()),
    }
}

pub(crate) fn ping() -> Command {
    Command::Ping {
        session: PduSessionId::new(1).unwrap(),
        to: Ipv4Addr::new(198, 51, 100, 1),
    }
}
