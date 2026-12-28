//! Where the packets for a phone with two gNBs go, at each of the two (TS 37.340 §10.2.2 to §10.5.2).
//! The test plays the core, the phone and the other gNBs. What the gNBs say apart from that is in
//! `second.rs` and `guests.rs`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{
    Bench, Did, GNB, OTHER_GNB, PHONE, THIRD_GNB, UPF, arrive_with, flow, good, session, set_up,
    xn::{
        GUEST_KEY, THERE, about, after, confirm_all, connected, from_phone, guest_request,
        guest_session, with_session, xn,
    },
};
use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{self, ModifyIndicationTransfer, Transfer, Tunnel, TunnelAddress},
    rrc::{self, SecondGnbCommand},
    traffic::TunnelDatagram,
    xnap::{
        self, AddedSession, AfterRelease, Cause, CauseRadioNetwork, Changed, Forwarding,
        ForwardingAddresses, Outcome, PhoneChange, RefusedSession, SNodeAdditionRequestAcknowledge,
        SNodeChangeRequired, SNodeModificationRequest, SNodeModificationRequestAcknowledge,
        SNodeModificationRequestReject, SNodeReconfigurationComplete, SNodeReleaseConfirm,
        SNodeReleaseRequest, SNodeReleaseRequestAcknowledge, SessionForwarding, UeContextRelease,
        UeXnapId, XnSetupRequest, XnUAddressIndication,
    },
};
use rusty_core_crypto::key;
use rusty_core_gnb::{Command, Downlink, Event, Message, Uplink};
use rusty_core_node::NodeId;
use rusty_core_types::Teid;

/// The identity of the phone at its second gNB.
const IDENTITY: u16 = 9;

/// A packet of the UPF, or of another gNB that passes it on.
fn packet(tunnel: u32, number: u8) -> TunnelDatagram {
    let container = gtpu::Downlink::new(flow(1, 9).id);
    let packet = Packet {
        teid: Teid(tunnel),
        sequence: None,
        container: Some(PduSessionContainer::Downlink(container)),
        message: gtpu::Message::Data(&[number]),
    };
    TunnelDatagram::new(packet.encode().unwrap())
}

fn end(tunnel: u32) -> TunnelDatagram {
    let packet = Packet {
        teid: Teid(tunnel),
        sequence: None,
        container: None,
        message: gtpu::Message::EndMarker,
    };
    TunnelDatagram::new(packet.encode().unwrap())
}

fn upf(bench: &mut Bench, datagram: TunnelDatagram) -> Vec<String> {
    brief(&bench.send(UPF, Message::N3(datagram)))
}

fn other(bench: &mut Bench, datagram: TunnelDatagram) -> Vec<String> {
    brief(&bench.send(OTHER_GNB, Message::XnU(datagram)))
}

fn says(bench: &mut Bench, from: NodeId, message: impl Into<xnap::Message>) -> Vec<String> {
    brief(&xn(bench, from, message))
}

fn operator(bench: &mut Bench, command: Command) -> Vec<String> {
    brief(&bench.send(GNB, Message::Command(command)))
}

/// The last request to the core that is not answered yet.
#[derive(Default)]
struct Core(Option<ngap::PduSessionResourceModifyIndication>);

impl Core {
    fn note(&mut self, done: &[Did]) {
        for did in done {
            if let Did::ToAmf(ngap::Message::PduSessionResourceModifyIndication(request)) = did {
                assert!(self.0.is_none(), "one at a time");
                self.0 = Some(request.clone());
            }
        }
    }

    fn answers(&mut self, bench: &mut Bench) -> Vec<String> {
        let done = bench.amf(confirm_all(&self.0.take().unwrap()));
        self.note(&done);
        brief(&done)
    }

    fn refuses(&mut self, bench: &mut Bench) -> Vec<String> {
        let mut request = self.0.take().unwrap();
        request.sessions.clear();
        let done = bench.amf(confirm_all(&request));
        self.note(&done);
        brief(&done)
    }
}

/// What matters here of what the gNB did.
fn brief(done: &[Did]) -> Vec<String> {
    done.iter().filter_map(brief_one).collect()
}

fn brief_one(did: &Did) -> Option<String> {
    let name = |gnb: &NodeId| {
        let names = [(GNB, "own"), (OTHER_GNB, "other"), (THIRD_GNB, "third")];
        names.iter().find(|(id, _)| id == gnb).unwrap().1
    };
    Some(match did {
        Did::ToAmf(ngap::Message::PduSessionResourceModifyIndication(request)) => {
            let sessions = request.sessions.iter().map(|item| {
                let transfer = ModifyIndicationTransfer::decode(&item.transfer.0).unwrap();
                assert_eq!(transfer.flows, [flow(1, 9).id]);
                format!(" {}:{}", item.session.get(), tunnel(transfer.downlink))
            });
            format!("core, send{}", sessions.collect::<String>())
        }
        Did::ToPhone(PHONE, Downlink::Data { packet, .. }) => {
            format!("phone gets {}", packet.octets[0])
        }
        Did::Forwarded(gnb, datagram) => {
            let packet = Packet::decode(&datagram.octets).unwrap();
            let what = match packet.message {
                gtpu::Message::Data(octets) => octets[0].to_string(),
                gtpu::Message::EndMarker => "end".to_owned(),
                _ => return None,
            };
            format!("{} gets {what} in {}", name(gnb), packet.teid.0)
        }
        Did::ToGnb(gnb, message) => {
            let what = match message {
                xnap::Message::XnUAddressIndication(it) => addresses(&it.addresses.0),
                xnap::Message::SNodeChangeConfirm(it) => {
                    let moved = it.moved.as_ref().map(|it| addresses(&it.0));
                    format!("replaced,{}", moved.unwrap_or_default())
                }
                xnap::Message::SNodeReleaseConfirm(it) => {
                    let released = it.released.as_ref().map(|it| addresses(&it.0));
                    format!("stop,{}", released.unwrap_or_default())
                }
                xnap::Message::SNodeReleaseRequest(_) => "stop".to_owned(),
                xnap::Message::SNodeModificationRequest(_) => "change".to_owned(),
                xnap::Message::UeContextRelease(_) => "forget".to_owned(),
                _ => return None,
            };
            format!("{}, {what}", name(gnb))
        }
        Did::Reported(Event::PathMoved { session, gnb, .. }) => {
            format!("{} at {}", session.get(), name(gnb))
        }
        Did::Reported(Event::PathNotMoved { session, .. }) => {
            format!("{} refused", session.get())
        }
        Did::Reported(Event::PacketDropped(reason)) => format!("lost, {reason:?}"),
        _ => return None,
    })
}

fn tunnel(tunnel: Tunnel) -> String {
    let TunnelAddress::V4(address) = tunnel.address else {
        panic!("{tunnel:?}");
    };
    format!("{}/{}", address.octets()[3], tunnel.teid.0)
}

fn addresses(addresses: &[SessionForwarding]) -> String {
    let addresses = addresses.iter().map(|it| {
        assert_eq!(it.forwarding.flows, [flow(1, 9).id]);
        let there = tunnel(it.forwarding.downlink.unwrap());
        format!(" {}:{there}", it.session.get())
    });
    addresses.collect()
}

mod first {
    use super::*;

    /// The second gNB has this tunnel for the UPF, and one with a number that is 100 higher for what
    /// the first one passes on.
    fn added(number: u8, teid: u32) -> AddedSession {
        let there = |teid| Tunnel {
            address: TunnelAddress::V4([192, 0, 2, 2].into()),
            teid: Teid(teid),
        };
        AddedSession {
            session: session(number),
            downlink: there(teid),
            forwarding: Some(Forwarding {
                flows: vec![flow(1, 9).id],
                downlink: Some(there(teid + 100)),
            }),
            failed_flows: vec![],
        }
    }

    fn with_two(first_id: u32, sessions: Vec<AddedSession>) -> SNodeAdditionRequestAcknowledge {
        let command = SecondGnbCommand { identity: IDENTITY };
        SNodeAdditionRequestAcknowledge {
            first_id: UeXnapId(first_id),
            second_id: THERE,
            added: Some(sessions),
            not_added: None,
            container: Transfer(command.encode().to_vec()),
            diagnostics: None,
        }
    }

    fn add(bench: &mut Bench, gnb: NodeId) {
        let (phone, sessions) = (PHONE, vec![]);
        operator(
            bench,
            Command::AddSecond {
                phone,
                gnb,
                sessions,
            },
        );
    }

    /// The phone has the sessions 5 and 6, in the tunnels 1 and 2 of its gNB.
    fn alone() -> Bench {
        let mut bench = with_session();
        bench.amf(set_up(vec![good(6)]));
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        assert_eq!(upf(&mut bench, packet(2, 2)), ["phone gets 2"]);
        bench
    }

    fn uses_second(bench: &mut Bench, core: &mut Core) -> Vec<String> {
        let done = bench.phone(PHONE, Uplink::UsesSecond { identity: IDENTITY });
        core.note(&done);
        brief(&done)
    }

    /// Another gNB has both sessions in its tunnels 5 and 6, and the core sends the packets there.
    fn shared() -> (Bench, Core) {
        let mut bench = alone();
        add(&mut bench, OTHER_GNB);
        let answer = with_two(1, vec![added(5, 5), added(6, 6)]);
        assert_eq!(says(&mut bench, OTHER_GNB, answer), [""; 0]);
        // The phone does not listen there yet.
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        let mut core = Core::default();
        let done = uses_second(&mut bench, &mut core);
        assert_eq!(done, ["core, send 5:2/5 6:2/6"]);
        (bench, core)
    }

    fn moved() -> (Bench, Core) {
        let (mut bench, mut core) = shared();
        upf(&mut bench, end(1));
        upf(&mut bench, end(2));
        assert_eq!(core.answers(&mut bench), ["5 at other", "6 at other"]);
        assert!(bench.gnb().is_settled());
        (bench, core)
    }

    fn release(bench: &mut Bench, core: &mut Core) -> Vec<String> {
        let command = Message::Command(Command::ReleaseSecond { phone: PHONE });
        let done = bench.send(GNB, command);
        core.note(&done);
        brief(&done)
    }

    fn stopped() -> SNodeReleaseRequestAcknowledge {
        SNodeReleaseRequestAcknowledge {
            first_id: UeXnapId(1),
            second_id: Some(THERE),
            diagnostics: None,
        }
    }

    /// TS 37.340 §10.2.2, steps 8 to 12.
    #[test]
    fn packets_go_on_to_the_second_gnb_until_the_core_sends_them_there() {
        let (mut bench, mut core) = shared();
        bench.save_and_load();
        assert_eq!(upf(&mut bench, packet(1, 1)), ["other gets 1 in 105"]);
        assert_eq!(upf(&mut bench, packet(2, 2)), ["other gets 2 in 106"]);
        assert_eq!(upf(&mut bench, end(1)), ["other gets end in 105"]);
        assert_eq!(core.answers(&mut bench), ["5 at other", "6 at other"]);
        // The answer does not say that nothing is on its way.
        assert_eq!(upf(&mut bench, packet(2, 3)), ["other gets 3 in 106"]);
        assert_eq!(brief(&bench.run_until(after(60))), [""; 0]);
        // The end marker is lost, so the gNB gives up by itself.
        assert_eq!(upf(&mut bench, packet(2, 4)), ["phone gets 4"]);
    }

    /// TS 37.340 §10.3.2, §10.4.2.
    #[test]
    fn packets_come_back_in_new_tunnels() {
        let (mut bench, mut core) = moved();
        let done = release(&mut bench, &mut core);
        let expected = [
            "other,  5:1/4 6:1/6",
            "other, stop",
            "core, send 5:1/3 6:1/5",
        ];
        assert_eq!(done, expected);
        bench.save_and_load();
        assert_eq!(other(&mut bench, packet(4, 1)), ["phone gets 1"]);
        // Something else can still come from the other gNB, and goes first.
        assert_eq!(upf(&mut bench, packet(3, 3)), [""; 0]);
        assert_eq!(other(&mut bench, packet(4, 2)), ["phone gets 2"]);
        assert_eq!(other(&mut bench, end(4)), ["phone gets 3"]);
        assert_eq!(upf(&mut bench, packet(3, 4)), ["phone gets 4"]);
        // The other gNB may go when both it and the core have answered.
        assert_eq!(says(&mut bench, OTHER_GNB, stopped()), [""; 0]);
        assert!(!bench.gnb().is_settled());
        let done = core.answers(&mut bench);
        assert_eq!(done, ["5 at own", "6 at own", "other, forget"]);
        assert!(bench.gnb().is_settled());
        // The end marker for the other session gets lost.
        assert_eq!(upf(&mut bench, packet(5, 5)), [""; 0]);
        assert_eq!(brief(&bench.run_until(after(1))), ["phone gets 5"]);
    }

    /// The other gNB answers a request to give one session back.
    #[test]
    fn a_session_comes_back_alone() {
        let (mut bench, mut core) = moved();
        let command = Command::MoveSessions {
            phone: PHONE,
            to_second: vec![],
            to_first: vec![session(5)],
        };
        let done = operator(&mut bench, command);
        assert_eq!(done, ["other,  5:1/4", "other, change"]);
        let answer = SNodeModificationRequestAcknowledge {
            first_id: UeXnapId(1),
            second_id: THERE,
            changed: Some(Changed {
                released: vec![session(5)],
                ..Changed::default()
            }),
            not_changed: None,
            container: None,
            diagnostics: None,
        };
        let done = xn(&mut bench, OTHER_GNB, answer);
        core.note(&done);
        assert_eq!(brief(&done), ["core, send 5:1/3"]);
        assert_eq!(core.answers(&mut bench), ["5 at own"]);
        assert!(bench.gnb().is_settled());
    }

    /// What changes while the core is busy waits, and then only the last state counts.
    #[test]
    fn the_core_hears_of_one_change_at_a_time() {
        let (mut bench, mut core) = shared();
        assert_eq!(upf(&mut bench, packet(1, 1)), ["other gets 1 in 105"]);
        let done = release(&mut bench, &mut core);
        assert_eq!(done, ["other,  5:1/4 6:1/6", "other, stop"]);
        // This goes to the other gNB and back.
        assert_eq!(upf(&mut bench, packet(1, 2)), ["other gets 2 in 105"]);
        assert_eq!(upf(&mut bench, end(1)), ["other gets end in 105"]);
        let done = core.answers(&mut bench);
        let expected = ["5 at other", "6 at other", "core, send 5:1/3 6:1/5"];
        assert_eq!(done, expected);
        says(&mut bench, OTHER_GNB, stopped());
        let done = core.answers(&mut bench);
        assert_eq!(done, ["5 at own", "6 at own", "other, forget"]);
        // One end marker got lost. The tunnel ends anyway.
        bench.run_until(after(60));
        assert_eq!(upf(&mut bench, packet(2, 3)), ["lost, UnknownTunnel"]);
        // Nothing has to come before these any more.
        assert_eq!(upf(&mut bench, packet(3, 4)), ["phone gets 4"]);
    }

    /// The gNB waits as long for the second answer as for the first.
    #[test]
    fn the_core_has_time_to_answer() {
        let (mut bench, mut core) = moved();
        bench.run_until(after(10));
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        assert_eq!(brief(&bench.run_until(after(29))), [""; 0]);
    }

    /// Then the second gNB has to give all back.
    #[test]
    fn the_second_gnb_does_not_give_a_session_back() {
        let (mut bench, _) = moved();
        let command = Command::MoveSessions {
            phone: PHONE,
            to_second: vec![],
            to_first: vec![session(5)],
        };
        operator(&mut bench, command);
        let answer = SNodeModificationRequestReject {
            first_id: UeXnapId(1),
            second_id: THERE,
            cause: Some(Cause::RadioNetwork(CauseRadioNetwork::Unspecified)),
            diagnostics: None,
        };
        let done = says(&mut bench, OTHER_GNB, answer);
        assert_eq!(done[..2], ["other,  5:1/6 6:1/8", "other, stop"]);
    }

    /// The core may have got the request, so it has to hear of the change in any case.
    #[test]
    fn the_core_hears_that_all_is_as_before() {
        let (mut bench, mut core) = shared();
        restarts(&mut bench);
        core.0 = None;
        let done = bench.run_until(after(20));
        core.note(&done);
        assert_eq!(brief(&done), ["core, send 5:1/1 6:1/2"]);
    }

    /// The second gNB wants another one to take its place, and that one agrees.
    fn third_accepts(bench: &mut Bench) {
        let (target, ..) = about(3);
        let request = SNodeChangeRequired {
            first_id: UeXnapId(1),
            second_id: THERE,
            target,
            cause: Some(Cause::RadioNetwork(CauseRadioNetwork::SnMobility)),
            container: Transfer(rrc::SECOND_GNB_STATE.to_vec()),
        };
        says(bench, OTHER_GNB, request);
        let answer = with_two(2, vec![added(5, 7), added(6, 8)]);
        // The old one goes on until the phone is at the new one.
        assert_eq!(says(bench, THIRD_GNB, answer), [""; 0]);
    }

    /// TS 37.340 §10.5.2: the packets go from one second gNB to the next through the first.
    #[test]
    fn another_gnb_takes_the_place_of_the_second_one() {
        let (mut bench, mut core) = moved();
        third_accepts(&mut bench);
        let done = uses_second(&mut bench, &mut core);
        let expected = ["other, replaced, 5:1/4 6:1/6", "core, send 5:2/7 6:2/8"];
        assert_eq!(done, expected);
        assert_eq!(other(&mut bench, packet(4, 1)), ["third gets 1 in 107"]);
        // The UPF never sends in the tunnel in between, so this is the end for the third one.
        assert_eq!(other(&mut bench, end(4)), ["third gets end in 107"]);
        let done = core.answers(&mut bench);
        assert_eq!(done, ["5 at third", "6 at third", "other, forget"]);
    }

    /// Without the core, the session goes back to the first gNB, which gets its packets anyway.
    #[test]
    fn the_core_does_not_send_packets_to_the_second_gnb() {
        let (mut bench, mut core) = shared();
        let done = core.refuses(&mut bench);
        assert_eq!(done, ["5 refused", "6 refused", "other, stop"]);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        assert_eq!(says(&mut bench, OTHER_GNB, stopped()), ["other, forget"]);
        assert!(bench.gnb().is_settled());
        assert_eq!(brief(&bench.run_until(after(60))), [""; 0]);
    }

    /// Then the gNB asks three times.
    #[test]
    fn the_core_does_not_send_packets_back() {
        let (mut bench, mut core) = moved();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        for second in 1..=2 {
            assert_eq!(core.refuses(&mut bench), [""; 0]);
            let done = bench.run_until(after(second));
            core.note(&done);
            assert_eq!(brief(&done), ["core, send 5:1/3 6:1/5"]);
        }
        // It works at last.
        let mut lucky =
            Bench(serde_json::from_str(&serde_json::to_string(&bench.0).unwrap()).unwrap());
        let request = core.0.clone();
        let done = core.answers(&mut lucky);
        assert_eq!(done, ["5 at own", "6 at own", "other, forget"]);
        core.0 = request;
        let done = core.refuses(&mut bench);
        assert_eq!(done, ["5 refused", "6 refused", "other, forget"]);
        assert!(bench.gnb().is_settled());
    }

    /// A message can get lost, so nobody knows where the packets go. The gNB asks again, and gives
    /// up after the third time.
    #[test]
    fn the_core_does_not_answer() {
        let (mut bench, mut core) = shared();
        assert_eq!(brief(&bench.run_until(after(19))), [""; 0]);
        for second in [20, 40] {
            core.0 = None;
            let done = bench.run_until(after(second));
            core.note(&done);
            assert_eq!(brief(&done), ["core, send 5:2/5 6:2/6"]);
        }
        let done = brief(&bench.run_until(after(60)));
        assert_eq!(done, ["5 refused", "6 refused", "other, stop"]);
    }

    #[test]
    fn nothing_is_left_of_a_phone_that_leaves_meanwhile() {
        let (mut bench, mut core) = shared();
        release(&mut bench, &mut core);
        bench.phone(PHONE, Uplink::Release);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["lost, UnknownTunnel"]);
        assert_eq!(other(&mut bench, packet(4, 1)), ["lost, UnknownTunnel"]);
    }

    /// The phone leaves the second gNB before the core has said whether it sends packets there.
    #[test]
    fn the_core_never_sends_packets_anywhere_else() {
        let (mut bench, mut core) = shared();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        let done = core.refuses(&mut bench);
        assert_eq!(done, ["5 refused", "6 refused", "core, send 5:1/3 6:1/5"]);
        for second in 1..=2 {
            core.refuses(&mut bench);
            let done = bench.run_until(after(second));
            core.note(&done);
        }
        let done = core.refuses(&mut bench);
        assert_eq!(done, ["5 refused", "6 refused", "other, forget"]);
        // So the tunnels stay as they were.
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        assert_eq!(upf(&mut bench, packet(2, 2)), ["phone gets 2"]);
        assert!(bench.gnb().is_settled());
    }

    /// The answer can be lost, so the core may send packets to the second gNB. What the gNB asks for
    /// is not what it asked before.
    #[test]
    fn the_gnb_asks_again_if_it_does_not_know_where_the_core_sends_packets() {
        let (mut bench, mut core) = shared();
        let command = Command::MoveSessions {
            phone: PHONE,
            to_second: vec![],
            to_first: vec![session(5)],
        };
        operator(&mut bench, command);
        let answer = |released: Vec<_>| SNodeModificationRequestAcknowledge {
            first_id: UeXnapId(1),
            second_id: THERE,
            changed: Some(Changed {
                released,
                ..Changed::default()
            }),
            not_changed: None,
            container: None,
            diagnostics: None,
        };
        says(&mut bench, OTHER_GNB, answer(vec![session(5)]));
        core.0 = None;
        let done = bench.run_until(after(20));
        core.note(&done);
        assert_eq!(brief(&done), ["core, send 5:1/3 6:2/6"]);
    }

    /// While a third gNB is about to take over, the gNB asks for nothing that would be wrong at once.
    #[test]
    fn the_gnb_does_not_ask_again_while_the_second_gnb_changes() {
        let (mut bench, mut core) = shared();
        assert_eq!(brief(&bench.run_until(after(19))), [""; 0]);
        third_accepts(&mut bench);
        assert_eq!(brief(&bench.run_until(after(20))), [""; 0]);
        core.0 = None;
        let done = uses_second(&mut bench, &mut core);
        let expected = ["other, replaced, 5:1/4 6:1/6", "core, send 5:2/7 6:2/8"];
        assert_eq!(done, expected);
    }

    /// The end markers get lost, and also what would come instead of them.
    #[test]
    fn packets_wait_for_a_second() {
        let (mut bench, mut core) = moved();
        release(&mut bench, &mut core);
        assert_eq!(upf(&mut bench, packet(3, 1)), [""; 0]);
        core.answers(&mut bench);
        assert_eq!(brief(&bench.run_until(after(0))), [""; 0]);
        assert_eq!(brief(&bench.run_until(after(1))), ["phone gets 1"]);
    }

    fn restarts(bench: &mut Bench) {
        let (gnb, tracking_areas, amf_regions) = about(2);
        let anew = XnSetupRequest {
            gnb,
            tracking_areas,
            amf_regions,
        };
        assert_eq!(says(bench, OTHER_GNB, anew), [""; 0]);
    }

    #[test]
    fn packets_stay_here_if_the_second_gnb_starts_anew() {
        let (mut bench, mut core) = shared();
        restarts(&mut bench);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        let done = core.answers(&mut bench);
        assert_eq!(done, ["5 at other", "6 at other", "core, send 5:1/1 6:1/2"]);
        assert_eq!(core.answers(&mut bench), ["5 at own", "6 at own"]);
        assert_eq!(upf(&mut bench, packet(1, 2)), ["phone gets 2"]);
        assert!(bench.gnb().is_settled());
    }

    #[test]
    fn nothing_moves_if_the_phone_does_not_use_the_second_gnb() {
        let mut bench = alone();
        add(&mut bench, OTHER_GNB);
        let answer = with_two(1, vec![added(5, 5), added(6, 6)]);
        says(&mut bench, OTHER_GNB, answer);
        let done = bench.phone(PHONE, Uplink::LostSecond { identity: IDENTITY });
        assert_eq!(brief(&done), ["other, stop"]);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        assert_eq!(says(&mut bench, OTHER_GNB, stopped()), ["other, forget"]);
    }
}

mod second {
    use super::*;

    const FIRST: UeXnapId = UeXnapId(9);
    const HERE: UeXnapId = UeXnapId(1);

    /// This gNB has the sessions 5 and 6 of a phone, in the tunnels 1 and 3. The first gNB passes
    /// packets on in 2 and 4.
    fn expecting() -> Bench {
        let mut bench = connected();
        let sessions = [5, 6].map(|number| {
            let mut wanted = guest_session(number);
            wanted.0.forwarding = vec![flow(1, 9).id];
            wanted
        });
        says(&mut bench, OTHER_GNB, guest_request(sessions.into()));
        bench
    }

    fn arrives(bench: &mut Bench) -> Vec<String> {
        let key = key::KGnb::from_bytes(GUEST_KEY);
        let done = bench.phone(PHONE, arrive_with(1, &key));
        let complete = SNodeReconfigurationComplete {
            first_id: FIRST,
            second_id: HERE,
            outcome: Some(Outcome::Applied(None)),
        };
        assert_eq!(says(bench, OTHER_GNB, complete), [""; 0]);
        brief(&done)
    }

    fn serving() -> Bench {
        let mut bench = expecting();
        arrives(&mut bench);
        other(&mut bench, end(2));
        other(&mut bench, end(4));
        bench
    }

    /// The first gNB wants the packets of the session 5 in its tunnel 50, and those of 6 in 60.
    fn wanted(sessions: &[u8]) -> Vec<SessionForwarding> {
        let sessions = sessions.iter().map(|number| SessionForwarding {
            session: session(*number),
            forwarding: Forwarding {
                flows: vec![flow(1, 9).id],
                downlink: Some(Tunnel {
                    address: TunnelAddress::V4([192, 0, 2, 2].into()),
                    teid: Teid(u32::from(*number) * 10),
                }),
            },
        });
        sessions.collect()
    }

    fn where_to(sessions: &[u8]) -> XnUAddressIndication {
        XnUAddressIndication {
            first_id: FIRST,
            second_id: HERE,
            addresses: ForwardingAddresses(wanted(sessions)),
        }
    }

    const CAUSE: Option<Cause> = Some(Cause::RadioNetwork(CauseRadioNetwork::NormalRelease));
    const STOP: SNodeReleaseRequest = SNodeReleaseRequest {
        first_id: FIRST,
        second_id: Some(HERE),
        cause: CAUSE,
    };
    const FORGET: UeContextRelease = UeContextRelease {
        source_id: HERE,
        target_id: FIRST,
    };

    fn change(to_release: &[u8], to_add: &[u8]) -> SNodeModificationRequest {
        let to_release = to_release.iter().map(|number| RefusedSession {
            session: session(*number),
            cause: None,
        });
        SNodeModificationRequest {
            first_id: FIRST,
            second_id: HERE,
            cause: CAUSE,
            change: Some(PhoneChange {
                to_release: to_release.collect(),
                to_add: to_add.iter().map(|it| guest_session(*it)).collect(),
                ..PhoneChange::default()
            }),
        }
    }

    fn sends(bench: &mut Bench, number: u8) -> bool {
        let done = bench.phone(PHONE, from_phone(number));
        matches!(done[..], [Did::ToUpf(_)])
    }

    /// TS 37.340 §10.2.2, step 8.
    #[test]
    fn packets_of_the_first_gnb_come_first() {
        let mut bench = expecting();
        assert_eq!(other(&mut bench, packet(2, 1)), [""; 0]);
        assert_eq!(arrives(&mut bench), ["phone gets 1"]);
        assert_eq!(upf(&mut bench, packet(1, 3)), [""; 0]);
        assert_eq!(other(&mut bench, packet(2, 2)), ["phone gets 2"]);
        assert_eq!(other(&mut bench, end(2)), ["phone gets 3"]);
        assert_eq!(upf(&mut bench, packet(1, 4)), ["phone gets 4"]);
    }

    /// TS 37.340 §10.4.2, steps 1 to 9.
    #[test]
    fn packets_go_back_until_the_first_gnb_needs_nothing_more() {
        let mut bench = serving();
        assert_eq!(says(&mut bench, OTHER_GNB, where_to(&[5, 6])), [""; 0]);
        // The phone does not know it yet.
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        says(&mut bench, OTHER_GNB, STOP);
        bench.save_and_load();
        assert_eq!(upf(&mut bench, packet(1, 2)), ["other gets 2 in 50"]);
        assert_eq!(upf(&mut bench, packet(3, 3)), ["other gets 3 in 60"]);
        assert!(sends(&mut bench, 5));
        assert_eq!(upf(&mut bench, end(1)), ["other gets end in 50"]);
        says(&mut bench, OTHER_GNB, FORGET);
        assert_eq!(bench.gnb().known_guests(), 0);
        assert!(!sends(&mut bench, 5));
        // This one is late.
        assert_eq!(upf(&mut bench, packet(3, 4)), ["other gets 4 in 60"]);
        assert_eq!(upf(&mut bench, end(3)), ["other gets end in 60"]);
        assert_eq!(upf(&mut bench, packet(3, 5)), ["lost, UnknownTunnel"]);
    }

    /// The core can be faster than the first gNB.
    #[test]
    fn the_core_ends_the_tunnel_before_the_first_gnb_says_why() {
        let mut bench = serving();
        assert_eq!(upf(&mut bench, end(1)), [""; 0]);
        // It sends something there after all.
        assert_eq!(upf(&mut bench, end(3)), [""; 0]);
        assert_eq!(upf(&mut bench, packet(3, 1)), ["phone gets 1"]);
        says(&mut bench, OTHER_GNB, where_to(&[5, 6]));
        bench.save_and_load();
        let done = says(&mut bench, OTHER_GNB, STOP);
        assert_eq!(done, ["other gets end in 50"]);
        assert_eq!(upf(&mut bench, packet(3, 2)), ["other gets 2 in 60"]);
    }

    /// The two messages of the first gNB can overtake each other.
    #[test]
    fn the_addresses_come_late() {
        let mut bench = serving();
        says(&mut bench, OTHER_GNB, STOP);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        says(&mut bench, OTHER_GNB, where_to(&[5]));
        assert_eq!(upf(&mut bench, packet(1, 2)), ["other gets 2 in 50"]);
        assert_eq!(upf(&mut bench, packet(3, 3)), ["phone gets 3"]);

        let mut bench = serving();
        says(&mut bench, OTHER_GNB, change(&[5], &[]));
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        says(&mut bench, OTHER_GNB, where_to(&[5]));
        assert_eq!(upf(&mut bench, packet(1, 2)), ["other gets 2 in 50"]);
    }

    /// TS 37.340 §10.3.2.
    #[test]
    fn a_session_goes_back_alone() {
        let mut bench = serving();
        says(&mut bench, OTHER_GNB, where_to(&[5]));
        says(&mut bench, OTHER_GNB, change(&[5], &[]));
        let sessions = |bench: &Bench| bench.gnb().guest_sessions(PHONE).collect::<Vec<_>>();
        assert_eq!(sessions(&bench), [session(6)]);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["other gets 1 in 50"]);
        assert_eq!(upf(&mut bench, packet(3, 2)), ["phone gets 2"]);
        // The phone does not know it yet.
        assert!(sends(&mut bench, 5));
        bench.save_and_load();
        let mut again =
            Bench(serde_json::from_str(&serde_json::to_string(&bench.0).unwrap()).unwrap());
        bench.run_until(after(14));
        assert!(sends(&mut bench, 5));
        bench.run_until(after(15));
        assert!(!sends(&mut bench, 5));
        assert!(sends(&mut bench, 6));

        // It comes again, with a new tunnel. What comes in the old one still goes back.
        says(&mut again, OTHER_GNB, change(&[], &[5]));
        assert_eq!(sessions(&again), [session(5), session(6)]);
        assert_eq!(upf(&mut again, packet(1, 3)), ["other gets 3 in 50"]);
        assert_eq!(upf(&mut again, packet(5, 4)), ["phone gets 4"]);
        again.run_until(after(60));
        assert!(sends(&mut again, 5));
    }

    /// The answers can overtake each other, and the first gNB believes the one that comes first.
    #[test]
    fn a_change_that_comes_twice_gets_the_same_answer() {
        let mut bench = connected();
        let first = guest_session(6);
        says(&mut bench, OTHER_GNB, guest_request(vec![first]));
        arrives(&mut bench);
        let mut request = change(&[], &[5]);
        let to_add = &mut request.change.as_mut().unwrap().to_add;
        to_add[0].0.forwarding = vec![flow(1, 9).id];
        let answers = [0; 2].map(|_| xn(&mut bench, OTHER_GNB, request.clone()));
        assert_eq!(answers[0], answers[1]);
        let Did::ToGnb(_, xnap::Message::SNodeModificationRequestAcknowledge(answer)) =
            &answers[0][0]
        else {
            panic!("{answers:?}");
        };
        let added = &answer.changed.as_ref().unwrap().added;
        assert!(added[0].forwarding.is_some());
    }

    /// Then only the first gNB can get the packets to the phone, once it has said where.
    #[test]
    fn packets_go_back_if_the_phone_is_gone() {
        let mut bench = serving();
        bench.phone(PHONE, Uplink::Release);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["lost, BetweenGnbs"]);
        let confirm = |released| SNodeReleaseConfirm {
            first_id: FIRST,
            second_id: HERE,
            released,
            diagnostics: None,
        };
        let addresses = Some(AfterRelease(wanted(&[5])));
        let done = says(&mut bench, OTHER_GNB, confirm(addresses));
        assert_eq!(done, [""; 0]);
        assert_eq!(upf(&mut bench, packet(1, 2)), ["other gets 2 in 50"]);
        assert_eq!(upf(&mut bench, packet(3, 3)), ["lost, BetweenGnbs"]);
    }

    /// The gNB wants to stop, and does so when the first one says that it may.
    #[test]
    fn a_gnb_that_wants_to_stop_goes_on_until_it_may() {
        let mut bench = serving();
        operator(&mut bench, Command::ReleaseSecond { phone: PHONE });
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        assert!(sends(&mut bench, 5));
    }
}
