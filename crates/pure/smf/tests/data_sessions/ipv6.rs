use rusty_core_codec::{
    pfcp::{PdnType, PhoneAddress},
    router::{Advertisement, Solicitation, link_local},
    sbi::npcf,
};
use std::net::Ipv6Addr;

use super::{policy::PCF, *};

/// The prefix that belongs to [`FIRST`].
const PREFIX: Ipv6Addr = Ipv6Addr::new(0x2001, 0xDB8, 0x0A2D, 2, 0, 0, 0, 0);

/// A network and phones that may have both versions.
fn both() -> Core {
    let mut config = config();
    for network in config.networks.values_mut().flat_map(BTreeMap::values_mut) {
        network.types = [SessionType::Ipv4v6].into();
    }
    Core::with(config)
}

fn any_type() -> SessionData {
    SessionData {
        types: Allowed {
            default: SessionType::Ipv4v6,
            other: vec![],
        },
        ..subscription()
    }
}

struct Opened {
    core: Core,
    context: SmContextRef,
    accept: EstablishmentAccept,
    for_gnb: SetupRequestTransfer,
}

/// The first phone gets a session of this type.
fn opened(session_type: SessionType) -> Opened {
    let mut opened = offered(session_type);
    let ready = opened.core.gnb_says(opened.context, gnb_is_ready());
    assert_eq!(ready.0, DONE);
    opened
}

/// The same, before the gNB answers.
fn offered(session_type: SessionType) -> Opened {
    let mut core = both();
    core.create_from(AMF, 1, "1", "internet", wants(session_type));
    core.answer_question(Ok(any_type()));
    let mut sent = core.sent();
    let transfer = transfer_in(sent.pop().unwrap().1);
    let Message::Nsmf(nsmf::Message::CreateSmContextResponse(created)) = &sent[0].1 else {
        panic!("{sent:?}");
    };
    let context = created.result.clone().unwrap().context;
    let (_, body) = read(transfer.operation.nas.as_ref());
    let Body::EstablishmentAccept(accept) = body else {
        panic!("{body:?}");
    };
    let Some(ToGnb::SetUp(for_gnb)) = &transfer.operation.gnb else {
        panic!("{transfer:?}");
    };
    let for_gnb = SetupRequestTransfer::decode(&for_gnb.0).unwrap();
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    Opened {
        core,
        context,
        accept,
        for_gnb,
    }
}

/// The phone sends a packet in its tunnel. Returns what the UPF sends because of that.
fn phone_sends(core: &mut Core, tunnel: Teid, packet: &[u8]) -> Vec<(NodeId, upf::Message)> {
    let flow = gtpu::Uplink::new(Qfi::new(1).unwrap());
    let octets = gtpu::Packet {
        teid: tunnel,
        sequence: None,
        container: Some(gtpu::PduSessionContainer::Uplink(flow)),
        message: gtpu::Message::Data(packet),
    };
    let datagram = TunnelDatagram::new(octets.encode().unwrap());
    core.network.user_traffic.clear();
    (core.network).arrive_at_upf(common::GNB, upf::Message::N3(datagram));
    std::mem::take(&mut core.network.user_traffic)
}

/// What the SMF answers.
fn smf_answers(core: &mut Core, from: NodeId, datagram: TunnelDatagram) -> Vec<(NodeId, Message)> {
    (core.network).arrive_at_smf(from, Message::N4u(datagram));
    core.sent()
}

fn question() -> Vec<u8> {
    let source = link_local(2);
    Solicitation { source }.encode().unwrap()
}

#[test]
fn a_phone_with_ipv6_asks_for_its_prefix_through_the_upf() {
    let Opened {
        mut core,
        accept,
        for_gnb,
        ..
    } = opened(SessionType::Ipv6);
    // The phone only learns the lower half of its address so far.
    let interface = [0, 0, 0, 0, 0, 0, 0, 2];
    assert_eq!(accept.address, Some(PduAddress::V6(interface)));
    assert_eq!(
        (accept.session_type, accept.cause),
        (SessionType::Ipv6, None)
    );
    assert_eq!(for_gnb.session_type, SessionType::Ipv6);
    let reported = Event::DataSessionOpened {
        supi: supi(1),
        session: number(),
        address: None,
        prefix: Some(PREFIX),
    };
    assert_eq!(core.reported(), [reported]);

    let sent = phone_sends(&mut core, for_gnb.uplink.teid, &question());
    let [(common::SMF, upf::Message::N4u(asked))] = &sent[..] else {
        panic!("{sent:?}");
    };
    let answered = smf_answers(&mut core, UPF, asked.clone());
    let [(UPF, Message::N4u(answer))] = &answered[..] else {
        panic!("{answered:?}");
    };
    core.network.user_traffic.clear();
    (core.network).arrive_at_upf(common::SMF, upf::Message::N4u(answer.clone()));
    let arrived = std::mem::take(&mut core.network.user_traffic);
    let [(common::GNB, upf::Message::N3(datagram))] = &arrived[..] else {
        panic!("{arrived:?}");
    };
    let packet = gtpu::Packet::decode(&datagram.octets).unwrap();
    assert_eq!(packet.teid, AT_GNB);
    let gtpu::Message::Data(octets) = packet.message else {
        panic!("{packet:?}");
    };
    let expected = Advertisement {
        source: link_local(1),
        destination: link_local(2),
        prefix: PREFIX,
    };
    assert_eq!(Advertisement::decode(octets), Some(expected));
}

/// A phone may ask before the UPF knows the way to it.
#[test]
fn an_early_question_is_answered_as_soon_as_the_phone_can_be_reached() {
    let Opened {
        mut core,
        context,
        for_gnb,
        ..
    } = offered(SessionType::Ipv6);
    let sent = phone_sends(&mut core, for_gnb.uplink.teid, &question());
    let [(common::SMF, upf::Message::N4u(asked))] = &sent[..] else {
        panic!("{sent:?}");
    };
    // Once for all questions.
    for _ in 0..2 {
        assert_eq!(smf_answers(&mut core, UPF, asked.clone()), []);
        assert!(!core.network.settle().0.contains(&Event::Ignored));
    }
    let is_answer = |sent: &(NodeId, Message)| matches!(sent, (UPF, Message::N4u(_)));
    core.update_from(AMF, context, None, Some(gnb_is_ready()));
    assert_eq!(core.sent().iter().filter(|sent| is_answer(sent)).count(), 1);
    let answered = smf_answers(&mut core, UPF, asked.clone());
    assert!(matches!(&answered[..], [sent] if is_answer(sent)));
}

#[test]
fn a_session_with_both_has_both_addresses() {
    let Opened {
        mut core, accept, ..
    } = opened(SessionType::Ipv4v6);
    let interface = [0, 0, 0, 0, 0, 0, 0, 2];
    assert_eq!(accept.address, Some(PduAddress::V4v6(FIRST, interface)));
    let reported = Event::DataSessionOpened {
        supi: supi(1),
        session: number(),
        address: Some(FIRST),
        prefix: Some(PREFIX),
    };
    assert_eq!(core.reported(), [reported]);
    let rules = core.rules();
    let phone = &rules.pdrs[&PdrId(2)].detection.phone[0];
    let addresses = Addresses::Both(FIRST, PREFIX);
    assert_eq!(phone.address, PhoneAddress::Given(addresses));
}

/// What the phone asks routers goes to the SMF, whatever other rules say, and the rest does not.
#[test]
fn the_smf_gets_only_questions_and_no_limit_stops_them() {
    let Opened { core, .. } = opened(SessionType::Ipv6);
    let rules = core.rules();
    let [uplink, questions] = [1, 4].map(|id| &rules.pdrs[&PdrId(id)]);
    assert!(questions.precedence < uplink.precedence);
    assert_eq!(questions.qers, []);
    assert_ne!(uplink.qers, []);
    let filters = questions.detection.filters.iter();
    let filters: Vec<_> = filters.map(|it| it.flow_description.as_deref()).collect();
    assert_eq!(filters, [Some("permit out 58 from ff02::2 to any")]);
    // The phone asks from a link-local address, which is not in its prefix.
    assert_eq!(questions.detection.phone, []);
}

/// The rules of a session with IPv4 are as if there was no IPv6.
#[test]
fn a_session_with_ipv4_needs_no_router() {
    let Opened { core, accept, .. } = opened(SessionType::Ipv4);
    assert_eq!(accept.address, Some(PduAddress::V4(FIRST)));
    let rules = core.rules();
    assert_eq!((rules.pdrs.len(), rules.fars.len()), (2, 2));
}

/// The PCF may decide by the type that the session has, which is not always what the phone wants.
#[test]
fn the_pcf_learns_the_type_of_the_session() {
    let mut config = config();
    config.pcf = Some(PCF);
    for network in config.networks.values_mut().flat_map(BTreeMap::values_mut) {
        network.types = [SessionType::Ipv6].into();
    }
    let mut core = Core::with(config);
    core.create_from(AMF, 1, "1", "internet", wants(SessionType::Ipv4v6));
    core.answer_question(Ok(any_type()));
    let (to, sent) = core.sent_one();
    let Message::Npcf(npcf::Message::CreateSmPolicy(request)) = sent else {
        panic!("{sent:?}");
    };
    assert_eq!(to, PCF);
    assert_eq!(request.operation.session_type, SessionType::Ipv6);
}

/// The address belongs to an IPv6 session too, and is free again after it.
#[test]
fn a_prefix_is_given_back() {
    let Opened {
        mut core, context, ..
    } = opened(SessionType::Ipv6);
    core.reported();
    core.release(context);
    core.sent();
    core.assert_nothing_is_left();
}

#[test]
fn only_the_upf_of_a_session_can_ask() {
    let Opened {
        mut core,
        context,
        for_gnb,
        ..
    } = opened(SessionType::Ipv6);
    core.sent();
    let ignored = |core: &mut Core| core.network.settle().0 == [Event::Ignored];
    core.network.settle();
    let sent = phone_sends(&mut core, for_gnb.uplink.teid, &question());
    let [(_, upf::Message::N4u(asked))] = &sent[..] else {
        panic!("{sent:?}");
    };
    let packet = gtpu::Packet::decode(&asked.octets).unwrap();
    let with = |teid, message| {
        let packet = gtpu::Packet {
            teid,
            message,
            ..packet
        };
        TunnelDatagram::new(packet.encode().unwrap())
    };
    let other_question = Advertisement {
        source: link_local(1),
        destination: link_local(2),
        prefix: PREFIX,
    };
    let other_question = other_question.encode().unwrap();
    let data = gtpu::Message::Data(&other_question);
    for (from, datagram) in [
        (NodeId::new(9, 9), asked.clone()),
        (UPF, with(Teid(packet.teid.0 + 1), packet.message)),
        (UPF, with(packet.teid, gtpu::Message::EndMarker)),
        (UPF, with(packet.teid, data)),
        (UPF, TunnelDatagram::new(vec![1])),
    ] {
        assert_eq!(smf_answers(&mut core, from, datagram), []);
        assert!(ignored(&mut core));
    }
    // Nor can a session that is over.
    core.release(context);
    core.sent();
    core.reported();
    assert_eq!(smf_answers(&mut core, UPF, asked.clone()), []);
    assert!(ignored(&mut core));
}

#[test]
fn the_upf_learns_the_type_of_the_session() {
    let mut core = both();
    let caught = core.catch(common::ESTABLISHMENT);
    core.create_from(AMF, 1, "1", "internet", wants(SessionType::Ipv4v6));
    core.answer_question(Ok(any_type()));
    core.network.run(Duration::ZERO);
    let request = pfcp::Message::decode(&caught.borrow()).unwrap().message;
    let pfcp::Body::SessionEstablishmentRequest(request) = request.body else {
        panic!("{request:?}");
    };
    assert_eq!(request.pdn_type, Some(PdnType::Ipv4v6));
}
