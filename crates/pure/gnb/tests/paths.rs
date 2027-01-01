//! Where the packets for a phone with two gNBs go, at each of the two (TS 37.340 §10.2.2 to §10.5.2).
//! The test plays the core, the phone and the other gNBs. What the gNBs say apart from that is in
//! `second.rs` and `guests.rs`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use core::time::Duration;

use common::{
    Bench, Did, GNB, OTHER_GNB, OTHER_PHONE, PHONE, THIRD_GNB, UPF, amf_id, arrive_with, config,
    connect, downlink_nas, flow, good, session, set_up,
    xn::{
        CAPABILITIES, FIRST_KEY, GUEST_KEY, THERE, about, after, confirm_all, connected,
        connected_as, from_phone, guest_request, guest_session, ready, with_session,
        with_session_on, xn,
    },
};
use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{self, ModifyIndicationTransfer, RanUeNgapId, Transfer, Tunnel, TunnelAddress},
    rrc::{self, SecondGnbCommand},
    traffic::{IpPacket, TunnelDatagram},
    xnap::{
        self, Activity, ActivityNotification, AddedSession, AddressForSession, AfterChange,
        AfterModification, AfterRelease, AnyCell, Cause, CauseRadioNetwork, Changed, Forwarding,
        Outcome, PhoneChange, RefusedSession, RestedPhone, ResumeCode, RetrieveUeContextRequest,
        SNodeAdditionRequest, SNodeAdditionRequestAcknowledge, SNodeChangeConfirm,
        SNodeChangeRequired, SNodeModificationConfirm, SNodeModificationRequest,
        SNodeModificationRequestAcknowledge, SNodeModificationRequestReject,
        SNodeReconfigurationComplete, SNodeReleaseConfirm, SNodeReleaseRequest,
        SNodeReleaseRequestAcknowledge, SNodeReleaseRequired, SessionForwarding, SessionToChange,
        UeContextRelease, UeXnapId, XnSetupRequest, XnUAddressIndication,
    },
};
use rusty_core_crypto::key;
use rusty_core_gnb::{
    Command, Config, Downlink, Event, Message, ResumeCause, Uplink, cell_identity,
};
use rusty_core_node::NodeId;
use rusty_core_types::{GnbId, STmsi, Teid};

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
        let mut answer = confirm_all(&self.0.take().unwrap());
        answer.failed = answer.modified.take();
        let done = bench.amf(answer);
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
                xnap::Message::XnUAddressIndication(it) => indicated(&it.sessions),
                xnap::Message::SNodeChangeConfirm(it) => {
                    let moved = it.moved.iter().flat_map(|it| &it.0);
                    let moved = moved.map(|it| SessionForwarding {
                        session: it.session,
                        forwarding: it.forwarding.clone().unwrap(),
                    });
                    let moved = addresses(&moved.collect::<Vec<_>>());
                    format!("replaced,{moved}")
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

fn indicated(sessions: &[AddressForSession]) -> String {
    let all = sessions.iter().filter_map(|it| {
        Some(SessionForwarding {
            session: it.session,
            forwarding: it.forwarding.clone()?,
        })
    });
    addresses(&all.collect::<Vec<_>>())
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
            protected: None,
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
                hears: true,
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

    /// Whoever starts to record a run needs the numbers of both, also if the other gNB has forgotten its own.
    #[test]
    fn a_first_gnb_knows_the_numbers_of_its_second_one() {
        let numbers = |bench: &Bench| {
            let all = bench.gnb().as_first();
            let all = all.map(|it| (it.other, it.first_id.0, it.second_id, it.phone));
            all.collect::<Vec<_>>()
        };
        let mut bench = alone();
        assert_eq!(numbers(&bench), []);
        add(&mut bench, OTHER_GNB);
        assert_eq!(numbers(&bench), [(OTHER_GNB, 1, None, Some(PHONE))]);
        let (mut bench, mut core) = shared();
        let both = [(OTHER_GNB, 1, Some(THERE), Some(PHONE))];
        assert_eq!(numbers(&bench), both);
        // It has not said yet that it stops.
        release(&mut bench, &mut core);
        assert_eq!(numbers(&bench), both);
        says(&mut bench, OTHER_GNB, stopped());
        assert_eq!(numbers(&bench), []);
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
        stopped_as(1)
    }

    fn stopped_as(first_id: u32) -> SNodeReleaseRequestAcknowledge {
        SNodeReleaseRequestAcknowledge {
            first_id: UeXnapId(first_id),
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
        assert_eq!(brief(&bench.run_until(after(39))), [""; 0]);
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
        let done = bench.run_until(after(30));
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

    /// The core has just been asked to send packets here again, but the phone has got a third gNB.
    fn third_after_release() -> (Bench, Core) {
        let (mut bench, mut core) = moved();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        add(&mut bench, THIRD_GNB);
        let answer = with_two(2, vec![added(5, 7), added(6, 8)]);
        says(&mut bench, THIRD_GNB, answer);
        assert_eq!(uses_second(&mut bench, &mut core), [""; 0]);
        (bench, core)
    }

    /// So the packets go on from here.
    #[test]
    fn a_session_comes_back_and_leaves_again() {
        let (mut bench, mut core) = third_after_release();
        assert_eq!(other(&mut bench, packet(4, 1)), ["third gets 1 in 107"]);
        assert_eq!(other(&mut bench, end(4)), [""; 0]);
        let done = core.answers(&mut bench);
        assert_eq!(done, ["5 at own", "6 at own", "core, send 5:2/7 6:2/8"]);
        assert_eq!(upf(&mut bench, packet(3, 2)), ["third gets 2 in 107"]);
        assert_eq!(upf(&mut bench, end(3)), ["third gets end in 107"]);
    }

    /// The core was never asked to send packets to the third gNB, so only this one can say there that nothing more
    /// comes. It does that behind the last packet.
    #[test]
    fn a_gnb_hears_that_the_upf_never_used_it() {
        for ends_first in [false, true] {
            let (mut bench, mut core) = shared();
            assert_eq!(release(&mut bench, &mut core)[1..], ["other, stop"]);
            says(&mut bench, OTHER_GNB, stopped());
            // The core has been asked for the other one, so the UPF says it there.
            assert_eq!(upf(&mut bench, end(1)), ["other gets end in 105"]);
            add(&mut bench, THIRD_GNB);
            let answer = with_two(2, vec![added(5, 7), added(6, 8)]);
            says(&mut bench, THIRD_GNB, answer);
            assert_eq!(uses_second(&mut bench, &mut core), [""; 0]);
            assert_eq!(other(&mut bench, packet(4, 1)), ["third gets 1 in 107"]);
            if ends_first {
                assert_eq!(other(&mut bench, end(4)), ["third gets end in 107"]);
            }
            bench.save_and_load();
            let done = release(&mut bench, &mut core);
            let back = ["third,  5:1/8 6:1/10", "third, stop"];
            if ends_first {
                assert_eq!(done, ["third gets end in 7", back[0], back[1]]);
            } else {
                assert_eq!(done, back);
                assert_eq!(other(&mut bench, packet(4, 2)), ["third gets 2 in 107"]);
                let expected = ["third gets end in 107", "third gets end in 7"];
                assert_eq!(other(&mut bench, end(4)), expected);
            }
        }
    }

    /// The core was asked for the second gNB, which has given the sessions back since, and refuses.
    #[test]
    fn a_gnb_hears_that_the_upf_will_not_use_it() {
        let (mut bench, mut core) = shared();
        release(&mut bench, &mut core);
        core.refuses(&mut bench);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["other gets 1 in 105"]);
        let expected = ["other gets end in 105", "other gets end in 5"];
        assert_eq!(upf(&mut bench, end(1)), expected);

        // Before, there was no answer. Then the refusal does not say that nothing goes there.
        let (mut bench, mut core) = shared();
        core.0 = None;
        core.note(&bench.run_until(after(30)));
        release(&mut bench, &mut core);
        core.refuses(&mut bench);
        assert_eq!(upf(&mut bench, end(1)), ["other gets end in 105"]);
    }

    /// The core refuses to use the second gNB, while a third one has its place already.
    #[test]
    fn a_gnb_hears_that_the_upf_will_not_use_it_although_another_one_follows() {
        let (mut bench, mut core) = shared();
        third_accepts(&mut bench);
        uses_second(&mut bench, &mut core);
        core.refuses(&mut bench);
        let expected = ["other gets end in 105", "other gets end in 5"];
        assert_eq!(upf(&mut bench, end(1)), expected);
        let expected = ["other gets end in 106", "other gets end in 6"];
        assert_eq!(upf(&mut bench, end(2)), expected);
    }

    /// Another phone uses a tunnel with the same number at the third gNB, and that has nothing to do with it.
    #[test]
    fn the_right_gnb_hears_that_the_upf_will_not_use_it() {
        let mut bench = two_phones();
        other_uses_third(&mut bench, 1, 5);
        let mut core = Core::default();
        // Once before, so that the tunnel here is newer than that of the other phone.
        for (first_id, teid) in [(2, 9), (3, 5)] {
            add(&mut bench, OTHER_GNB);
            let answer = with_two(first_id, vec![added(5, teid)]);
            says(&mut bench, OTHER_GNB, answer);
            uses_second(&mut bench, &mut core);
            if first_id == 2 {
                core.answers(&mut bench);
            }
            release(&mut bench, &mut core);
            says(&mut bench, OTHER_GNB, stopped_as(first_id));
            if first_id == 2 {
                core.answers(&mut bench);
            }
        }
        other(&mut bench, end(4));
        core.refuses(&mut bench);
        let mut all = bench.gnb().passed_on();
        let way = all.find(|it| it.phone == Some(PHONE) && it.next == Teid(105));
        let tunnel = way.unwrap().tunnel.0;
        drop(all);
        let expected = ["other gets end in 105", "other gets end in 5"];
        assert_eq!(upf(&mut bench, end(tunnel)), expected);
    }

    /// The UPF uses neither of two that have the sessions one after the other.
    #[test]
    fn each_gnb_hears_that_the_upf_will_not_use_it() {
        let (mut bench, mut core) = shared();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        add(&mut bench, THIRD_GNB);
        let answer = with_two(2, vec![added(5, 7), added(6, 8)]);
        says(&mut bench, THIRD_GNB, answer);
        uses_second(&mut bench, &mut core);
        release(&mut bench, &mut core);
        core.refuses(&mut bench);
        bench.save_and_load();
        let expected = ["other gets end in 105", "other gets end in 5"];
        assert_eq!(upf(&mut bench, end(1)), expected);
        let expected = ["third gets end in 107", "third gets end in 7"];
        assert_eq!(other(&mut bench, end(4)), expected);
    }

    /// The tunnel at the second gNB, which the core refuses to use, has the number of the new one here.
    #[test]
    fn a_refused_tunnel_of_another_gnb_can_have_any_number() {
        let mut bench = alone();
        let mut core = Core::default();
        add(&mut bench, OTHER_GNB);
        says(&mut bench, OTHER_GNB, with_two(1, vec![added(5, 3)]));
        uses_second(&mut bench, &mut core);
        release(&mut bench, &mut core);
        let present = |bench: &Bench| {
            let mut sessions = bench.gnb().data_sessions(PHONE);
            sessions.next().map(|(_, data)| data.downlink)
        };
        assert_eq!(present(&bench), Some(Teid(3)));
        core.refuses(&mut bench);
        assert_eq!(present(&bench), Some(Teid(3)));
    }

    /// The core refuses to send the packets back here, and then sends them to the third gNB. So the last ones on the
    /// way through this one come from the second one.
    #[test]
    fn the_end_goes_through_a_tunnel_that_the_core_refused() {
        for refuses_first in [false, true] {
            let (mut bench, mut core) = moved();
            release(&mut bench, &mut core);
            says(&mut bench, OTHER_GNB, stopped());
            if refuses_first {
                core.refuses(&mut bench);
            }
            add(&mut bench, THIRD_GNB);
            let answer = with_two(2, vec![added(5, 7), added(6, 8)]);
            says(&mut bench, THIRD_GNB, answer);
            uses_second(&mut bench, &mut core);
            if !refuses_first {
                core.refuses(&mut bench);
            }
            assert_eq!(other(&mut bench, packet(4, 1)), ["third gets 1 in 107"]);
            assert_eq!(other(&mut bench, end(4)), ["third gets end in 107"]);
        }
    }

    /// The second gNB does not agree to give one session back while the core refuses to send the packets of the other
    /// one there. That one is here already.
    #[test]
    fn only_the_session_that_should_come_back_stays_there() {
        let (mut bench, mut core) = shared();
        let command = Command::MoveSessions {
            phone: PHONE,
            to_second: vec![],
            to_first: vec![session(5)],
        };
        assert_eq!(
            operator(&mut bench, command),
            ["other,  5:1/4", "other, change"]
        );
        assert_eq!(core.refuses(&mut bench)[..2], ["5 refused", "6 refused"]);
        let answer = SNodeModificationRequestReject {
            first_id: UeXnapId(1),
            second_id: THERE,
            cause: Some(Cause::RadioNetwork(CauseRadioNetwork::Unspecified)),
            diagnostics: None,
        };
        let done = says(&mut bench, OTHER_GNB, answer);
        assert_eq!(done[..2], ["other,  5:1/6", "other, stop"]);
    }

    /// The UPF never sends in the tunnel that a session has here between two other gNBs, so no end
    /// marker of it closes that. The one of the gNB before gets lost.
    #[test]
    fn a_tunnel_in_between_ends_by_itself() {
        let (mut bench, mut core) = moved();
        third_accepts(&mut bench);
        uses_second(&mut bench, &mut core);
        release(&mut bench, &mut core);
        assert_eq!(other(&mut bench, packet(4, 1)), ["third gets 1 in 107"]);
        bench.run_until(after(60));
        assert_eq!(other(&mut bench, packet(4, 1)), ["lost, UnknownTunnel"]);
    }

    /// What was passed on before does not begin again.
    #[test]
    fn another_session_follows() {
        let mut bench = alone();
        add(&mut bench, OTHER_GNB);
        says(&mut bench, OTHER_GNB, with_two(1, vec![added(5, 5)]));
        let mut core = Core::default();
        uses_second(&mut bench, &mut core);
        assert_eq!(upf(&mut bench, end(1)), ["other gets end in 105"]);
        assert_eq!(core.answers(&mut bench), ["5 at other"]);
        let command = Command::MoveSessions {
            phone: PHONE,
            to_second: vec![session(6)],
            to_first: vec![],
        };
        operator(&mut bench, command);
        let answer = SNodeModificationRequestAcknowledge {
            first_id: UeXnapId(1),
            second_id: THERE,
            changed: Some(Changed {
                added: vec![added(6, 6)],
                ..Changed::default()
            }),
            not_changed: None,
            container: None,
            diagnostics: None,
        };
        let done = xn(&mut bench, OTHER_GNB, answer);
        assert_eq!(brief(&done), ["core, send 6:2/6"]);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        assert_eq!(upf(&mut bench, packet(2, 2)), ["other gets 2 in 106"]);
    }

    /// The second gNB does not want the packets that come here, and the UPF says that it stops.
    #[test]
    fn nothing_is_left_of_an_old_tunnel() {
        let mut bench = alone();
        add(&mut bench, OTHER_GNB);
        let mut session = added(5, 5);
        session.forwarding = None;
        says(&mut bench, OTHER_GNB, with_two(1, vec![session]));
        let mut core = Core::default();
        uses_second(&mut bench, &mut core);
        assert_eq!(upf(&mut bench, end(1)), [""; 0]);
        let has_ended = |bench: &Bench| {
            let state = serde_json::to_string(bench.gnb()).unwrap();
            state.contains(r#""ended":["00000001"]"#)
        };
        assert!(has_ended(&bench));
        core.answers(&mut bench);
        release(&mut bench, &mut core);
        assert!(!has_ended(&bench));
    }

    /// The core hears from the gNB where the phone goes, and not from this one, which still waits for the
    /// second gNB.
    #[test]
    fn the_core_is_not_asked_about_a_phone_that_goes_away() {
        let (mut bench, mut core) = moved();
        let better = bench.phone(PHONE, Uplink::HearsBetter(THIRD_GNB));
        core.note(&better);
        says(&mut bench, THIRD_GNB, ready(2));
        assert_eq!(says(&mut bench, OTHER_GNB, stopped()), [""; 0]);
        assert!(core.0.is_none());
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
        // It would refuse again.
        let hears = || Uplink::HearsSecond {
            others: vec![OTHER_GNB],
            is_weak: false,
        };
        assert_eq!(bench.phone(PHONE, hears()), []);
        assert_eq!(brief(&bench.run_until(after(60))), [""; 0]);
        assert_ne!(bench.phone(PHONE, hears()), []);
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
        // If it is sent here after all, it comes in the new tunnel.
        bench.run_until(after(60));
        assert_eq!(upf(&mut bench, packet(3, 1)), [""; 0]);
        assert_eq!(brief(&bench.run_until(after(61))), ["phone gets 1"]);
    }

    /// A message can get lost, so nobody knows where the packets go. The gNB asks again, and has them
    /// sent back after the third time.
    #[test]
    fn the_core_does_not_answer() {
        let (mut bench, mut core) = shared();
        assert_eq!(brief(&bench.run_until(after(29))), [""; 0]);
        for second in [30, 60] {
            core.0 = None;
            let done = bench.run_until(after(second));
            core.note(&done);
            assert_eq!(brief(&done), ["core, send 5:2/5 6:2/6"]);
        }
        let done = brief(&bench.run_until(after(90)));
        let back = [
            "other,  5:1/4 6:1/6",
            "other, stop",
            "core, send 5:1/3 6:1/5",
        ];
        assert_eq!(done[..2], ["5 refused", "6 refused"]);
        assert_eq!(done[2..], back);
        // The UPF may send there, and then says itself when that ends.
        assert_eq!(upf(&mut bench, end(1)), ["other gets end in 105"]);
    }

    #[test]
    fn nothing_is_left_of_a_phone_that_leaves_meanwhile() {
        let (mut bench, mut core) = shared();
        release(&mut bench, &mut core);
        bench.phone(PHONE, Uplink::Release);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["lost, UnknownTunnel"]);
        assert_eq!(other(&mut bench, packet(4, 1)), ["lost, UnknownTunnel"]);
    }

    /// The phone would take the sessions along, and the core would have to follow both at once. Here nobody
    /// answers for five seconds, so the phone stays.
    #[test]
    fn packets_change_sides_after_the_preparation_of_a_handover() {
        let go = Command::HandOver {
            phone: PHONE,
            to: THIRD_GNB,
            hears: true,
        };
        let (mut bench, mut core) = moved();
        assert_eq!(operator(&mut bench, go.clone()), [""; 0]);
        assert_eq!(
            release(&mut bench, &mut core),
            ["other,  5:1/4 6:1/6", "other, stop"]
        );
        says(&mut bench, OTHER_GNB, stopped());
        assert_eq!(brief(&bench.run_until(after(4))), [""; 0]);
        let done = brief(&bench.run_until(after(5)));
        assert_eq!(done, ["core, send 5:1/3 6:1/5"]);

        // The gNB still does not know whether the core has heard it, and asks again then.
        let (mut bench, _) = shared();
        bench.run_until(after(28));
        operator(&mut bench, go);
        assert_eq!(brief(&bench.run_until(after(32))), [""; 0]);
        let done = brief(&bench.run_until(after(34)));
        assert_eq!(done, ["core, send 5:2/5 6:2/6"]);
    }

    /// The gNB ends a connection with wrong numbers (TS 38.413 §10.6), whatever the core says.
    #[test]
    fn an_answer_can_be_about_another_phone() {
        let (mut bench, mut core) = shared();
        core.0.as_mut().unwrap().amf_ue_id = amf_id(8);
        assert_eq!(core.answers(&mut bench), ["other, stop"]);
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
        let done = bench.run_until(after(30));
        core.note(&done);
        assert_eq!(brief(&done), ["core, send 5:1/3 6:2/6"]);
    }

    /// While a third gNB is about to take over, the gNB asks for nothing that would be wrong at once.
    #[test]
    fn the_gnb_does_not_ask_again_while_the_second_gnb_changes() {
        let (mut bench, mut core) = shared();
        assert_eq!(brief(&bench.run_until(after(29))), [""; 0]);
        third_accepts(&mut bench);
        assert_eq!(brief(&bench.run_until(after(30))), [""; 0]);
        core.0 = None;
        let done = uses_second(&mut bench, &mut core);
        let expected = ["other, replaced, 5:1/4 6:1/6", "core, send 5:2/7 6:2/8"];
        assert_eq!(done, expected);
    }

    /// Then both of them are gone, and perhaps the core still sends packets to one.
    #[test]
    fn the_gnb_asks_for_what_the_core_may_send_to_a_gnb_that_is_gone() {
        let (mut bench, _) = shared();
        bench.run_until(after(29));
        third_accepts(&mut bench);
        assert_eq!(brief(&bench.run_until(after(30))), [""; 0]);
        restarts(&mut bench);
        let done = starts_anew(&mut bench, THIRD_GNB, 3);
        assert_eq!(done, ["core, send 5:1/1 6:1/2"]);
    }

    /// The phone leaves for a third gNB. The core hears from that one where it is.
    #[test]
    fn the_gnb_does_not_ask_again_about_a_phone_that_goes_away() {
        let (mut bench, _) = shared();
        bench.run_until(after(29));
        bench.phone(PHONE, Uplink::HearsBetter(THIRD_GNB));
        says(&mut bench, THIRD_GNB, ready(2));
        let done = brief(&bench.run_until(after(30)));
        assert!(!done.iter().any(|did| did.starts_with("core")), "{done:?}");
    }

    /// Each time in another tunnel, and the core only knows the first one yet.
    #[test]
    fn a_session_comes_back_twice() {
        let (mut bench, mut core) = moved();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        add(&mut bench, THIRD_GNB);
        says(
            &mut bench,
            THIRD_GNB,
            with_two(2, vec![added(5, 7), added(6, 8)]),
        );
        uses_second(&mut bench, &mut core);
        release(&mut bench, &mut core);
        let done = core.answers(&mut bench);
        assert_eq!(done, ["5 at own", "6 at own", "core, send 5:1/7 6:1/9"]);
    }

    /// The end marker gets lost, but the core has said that it sends the packets elsewhere.
    #[test]
    fn an_old_tunnel_ends_soon() {
        let (mut bench, mut core) = shared();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        core.refuses(&mut bench);
        core.answers(&mut bench);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["other gets 1 in 105"]);
        bench.run_until(after(6));
        assert_eq!(upf(&mut bench, packet(1, 1)), ["lost, UnknownTunnel"]);
    }

    /// The core was asked for the last time to send the packets in new tunnels of this gNB.
    fn last_try() -> (Bench, Core) {
        let (mut bench, mut core) = shared();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        core.refuses(&mut bench);
        for second in 1..=2 {
            core.refuses(&mut bench);
            let done = bench.run_until(after(second));
            core.note(&done);
        }
        (bench, core)
    }

    fn third_serves(bench: &mut Bench, core: &mut Core) {
        add(bench, THIRD_GNB);
        says(
            bench,
            THIRD_GNB,
            with_two(2, vec![added(5, 7), added(6, 8)]),
        );
        assert_eq!(uses_second(bench, core), [""; 0]);
    }

    /// Meanwhile, the sessions went to a third gNB, so it does not matter that the core refuses.
    #[test]
    fn a_refusal_comes_too_late() {
        let (mut bench, mut core) = last_try();
        third_serves(&mut bench, &mut core);
        let done = core.refuses(&mut bench);
        assert_eq!(done, ["5 refused", "6 refused", "core, send 5:2/7 6:2/8"]);
        // This goes to the other gNB, back, and to the third one.
        assert_eq!(upf(&mut bench, packet(1, 1)), ["other gets 1 in 105"]);
        assert_eq!(other(&mut bench, packet(4, 1)), ["third gets 1 in 107"]);
    }

    #[test]
    fn no_answer_comes_and_something_else_is_needed() {
        let (mut bench, mut core) = last_try();
        third_serves(&mut bench, &mut core);
        assert_eq!(brief(&bench.run_until(after(31))), [""; 0]);
        let done = brief(&bench.run_until(after(32)));
        assert_eq!(done, ["core, send 5:2/7 6:2/8"]);
    }

    /// The core may send the packets in the new tunnels or in the old ones. The gNB takes them in both, until an
    /// answer says that the core has done it. A refusal does not say what it did before.
    #[test]
    fn the_gnb_asks_until_it_knows_the_tunnel() {
        let (mut bench, mut core) = shared();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        for second in (30..=330).step_by(30) {
            core.0 = None;
            let done = bench.run_until(after(second));
            core.note(&done);
            assert_eq!(brief(&done), ["core, send 5:1/3 6:1/5"], "{second}");
            assert_eq!(brief(&bench.run_until(after(second + 27))), [""; 0]);
            let sequence = u8::try_from(second / 30).unwrap();
            for tunnel in [1, 3] {
                // It may wait a moment for packets of the other gNB that could come before it.
                let mut done = upf(&mut bench, packet(tunnel, sequence));
                done.extend(brief(
                    &bench.run_until(after(second + if tunnel == 1 { 28 } else { 29 })),
                ));
                assert_eq!(done, [format!("phone gets {sequence}")]);
            }
        }
        // Only the UPF knows the old tunnel, and its end says nothing about the new one.
        assert_eq!(other(&mut bench, packet(1, 1)), ["lost, UnknownTunnel"]);
        assert_eq!(bench.send(UPF, Message::N3(end(1))), []);
        assert_eq!(core.refuses(&mut bench), [""; 0]);
        assert_eq!(brief(&bench.run_until(after(388))), [""; 0]);
        let done = bench.run_until(after(389));
        core.note(&done);
        assert_eq!(brief(&done), ["core, send 5:1/3 6:1/5"]);
        let done = core.answers(&mut bench);
        assert_eq!(done, ["5 at own", "6 at own", "other, forget"]);
        assert_eq!(brief(&bench.run_until(after(500))), [""; 0]);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["lost, UnknownTunnel"]);
        assert_eq!(upf(&mut bench, packet(3, 99)), ["phone gets 99"]);
    }

    /// The same, but a third gNB has the sessions by then, so the gNB asks for that at once.
    #[test]
    fn a_refusal_after_silence_comes_too_late() {
        let (mut bench, mut core) = shared();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        for second in [30, 60] {
            core.0 = None;
            let done = bench.run_until(after(second));
            core.note(&done);
        }
        third_serves(&mut bench, &mut core);
        let done = core.refuses(&mut bench);
        assert_eq!(done, ["5 refused", "6 refused", "core, send 5:2/7 6:2/8"]);
    }

    /// An answer names all sessions of its request, so this one belongs to another request.
    #[test]
    fn an_answer_has_to_name_all_sessions() {
        let (mut bench, mut core) = shared();
        let mut answer = confirm_all(core.0.as_ref().unwrap());
        answer.modified.as_mut().unwrap().pop();
        assert_eq!(brief(&bench.amf(answer.clone())), [""; 0]);
        answer.failed = answer.modified.take();
        assert_eq!(brief(&bench.amf(answer)), [""; 0]);
        assert_eq!(core.answers(&mut bench), ["5 at other", "6 at other"]);
    }

    /// The first answer was a refusal, and the gNB is about to ask again, so nothing is open.
    #[test]
    fn a_second_answer_does_not_count() {
        let (mut bench, mut core) = moved();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        let answer = confirm_all(core.0.as_ref().unwrap());
        core.refuses(&mut bench);
        assert_eq!(brief(&bench.amf(answer)), [""; 0]);
        assert_eq!(
            brief(&bench.run_until(after(1))),
            ["core, send 5:1/3 6:1/5"]
        );
    }

    /// The UPF has sent a packet in the new tunnel although the core refuses.
    #[test]
    fn no_packet_is_left_in_a_tunnel_that_the_core_refuses() {
        let (mut bench, mut core) = last_try();
        assert_eq!(upf(&mut bench, packet(3, 9)), [""; 0]);
        let done = core.refuses(&mut bench);
        let expected = ["5 refused", "phone gets 9", "6 refused", "other, forget"];
        assert_eq!(done, expected);
    }

    /// The core still sends the packets of a session in its old tunnel when it ends the session.
    #[test]
    fn an_old_tunnel_ends_with_its_session() {
        let (mut bench, _) = last_try();
        assert_eq!(upf(&mut bench, packet(1, 1)), ["other gets 1 in 105"]);
        bench.amf(common::release(&[5]));
        assert_eq!(upf(&mut bench, packet(1, 1)), ["lost, UnknownTunnel"]);
    }

    /// The core goes on to send the packets of the old session elsewhere, but it can send those of the
    /// new one there.
    #[test]
    fn a_new_session_was_never_refused() {
        let (mut bench, mut core) = moved();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        for second in 1..=2 {
            core.refuses(&mut bench);
            let done = bench.run_until(after(second));
            core.note(&done);
        }
        core.refuses(&mut bench);
        bench.amf(common::release(&[5]));
        bench.amf(set_up(vec![good(5)]));
        add(&mut bench, THIRD_GNB);
        let answer = with_two(2, vec![added(5, 7), added(6, 8)]);
        says(&mut bench, THIRD_GNB, answer);
        // The other session comes back.
        let expected = ["core, send 5:2/7", "third,  6:1/9", "third, change"];
        assert_eq!(uses_second(&mut bench, &mut core), expected);
    }

    /// The phone is at a third gNB, but packets for it still come in its old tunnel.
    #[test]
    fn an_old_tunnel_outlives_the_phone_that_goes_away() {
        let (mut bench, _) = last_try();
        bench.phone(PHONE, Uplink::HearsBetter(THIRD_GNB));
        let done = says(&mut bench, THIRD_GNB, ready(2));
        let release = UeContextRelease {
            source_id: UeXnapId(2),
            target_id: THERE,
        };
        says(&mut bench, THIRD_GNB, release);
        assert!(
            bench.gnb().data_sessions(PHONE).next().is_none(),
            "{done:?}"
        );
        assert_eq!(upf(&mut bench, packet(1, 1)), ["other gets 1 in 105"]);
        bench.run_until(after(60));
        assert_eq!(upf(&mut bench, packet(1, 1)), ["lost, UnknownTunnel"]);
    }

    /// The same for a phone whose packets went straight to it from there, because the core has not answered.
    #[test]
    fn a_replaced_tunnel_outlives_the_phone_that_goes_away() {
        let (mut bench, mut core) = shared();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        bench.run_until(after(12));
        upf(&mut bench, packet(1, 1));
        assert_eq!(brief(&bench.run_until(after(14))), ["phone gets 1"]);
        bench.phone(PHONE, Uplink::HearsBetter(THIRD_GNB));
        let mut ready = ready(2);
        ready.admitted.as_mut().unwrap()[0].forwarding = Some(Forwarding {
            flows: vec![flow(1, 9).id],
            downlink: Some(Tunnel {
                address: TunnelAddress::V4([192, 0, 2, 3].into()),
                teid: Teid(7),
            }),
        });
        says(&mut bench, THIRD_GNB, ready);
        let release = UeContextRelease {
            source_id: UeXnapId(2),
            target_id: THERE,
        };
        says(&mut bench, THIRD_GNB, release);
        let done = upf(&mut bench, packet(1, 2));
        assert!(done[0].starts_with("third gets 2"), "{done:?}");
        bench.run_until(after(20));
        assert_eq!(upf(&mut bench, packet(1, 3)), ["lost, UnknownTunnel"]);
        // It has an end, or the gNB would keep it for ever.
        let state = serde_json::to_string(&bench.0).unwrap();
        let (_, replaced) = state.split_once(r#""replaced":{"00000001":{"#).unwrap();
        let (replaced, _) = replaced.split_once('}').unwrap();
        assert!(!replaced.contains("null"), "{replaced}");
    }

    /// The core refuses the new tunnel for good, so the session has the old one again.
    #[test]
    fn a_refused_tunnel_leads_to_the_old_one() {
        let (mut bench, mut core) = last_try();
        core.refuses(&mut bench);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        assert_eq!(upf(&mut bench, packet(3, 2)), ["phone gets 2"]);
        bench.amf(common::release(&[5]));
        for tunnel in [1, 3] {
            let done = upf(&mut bench, packet(tunnel, 3));
            assert_eq!(done, ["lost, UnknownTunnel"], "{tunnel}");
        }
    }

    /// Two phones with the session 5 in the tunnels 1 and 2 of their gNB.
    fn two_phones() -> Bench {
        let mut bench = with_session();
        let phone = OTHER_PHONE;
        let ids = (amf_id(8), RanUeNgapId(1));
        bench.phone(phone, connect());
        bench.amf(downlink_nas(8, 1));
        bench.amf(ngap::InitialContextSetupRequest {
            amf_ue_id: ids.0,
            ran_ue_id: ids.1,
            guami: "999-70-010041".parse().unwrap(),
            allowed_slices: config().slices,
            security_capabilities: CAPABILITIES,
            key: ngap::KGnb::from_bytes([7; 32]),
            nas: None,
            assistance: None,
            reports: None,
            slice_rates: None,
        });
        bench.amf(ngap::PduSessionResourceSetupRequest {
            amf_ue_id: ids.0,
            ran_ue_id: ids.1,
            ..set_up(vec![good(5)])
        });
        bench
    }

    /// The other phone uses the third gNB, which has this tunnel for the UPF.
    fn other_uses_third(bench: &mut Bench, first_id: u32, teid: u32) -> Core {
        let phone = OTHER_PHONE;
        operator(
            bench,
            Command::AddSecond {
                phone,
                gnb: THIRD_GNB,
                sessions: vec![],
                hears: true,
            },
        );
        says(bench, THIRD_GNB, with_two(first_id, vec![added(5, teid)]));
        let mut core = Core::default();
        core.note(&bench.phone(phone, Uplink::UsesSecond { identity: IDENTITY }));
        core
    }

    /// The core sends the packets back here, while a third gNB has the session already. So they can still come here
    /// after those from the second one. That it refuses to use a tunnel with the same number for another phone at
    /// the third gNB changes nothing.
    #[test]
    fn the_end_of_the_second_gnb_is_not_the_last_one_if_the_core_uses_the_tunnel() {
        let mut bench = two_phones();
        let mut core = Core::default();
        add(&mut bench, OTHER_GNB);
        says(&mut bench, OTHER_GNB, with_two(1, vec![added(5, 5)]));
        uses_second(&mut bench, &mut core);
        upf(&mut bench, end(1));
        core.answers(&mut bench);
        assert_eq!(release(&mut bench, &mut core)[0], "other,  5:1/4");
        says(&mut bench, OTHER_GNB, stopped());
        add(&mut bench, THIRD_GNB);
        says(&mut bench, THIRD_GNB, with_two(2, vec![added(5, 7)]));
        uses_second(&mut bench, &mut core);
        core.answers(&mut bench);
        other_uses_third(&mut bench, 3, 3).refuses(&mut bench);

        assert_eq!(other(&mut bench, packet(4, 1)), ["third gets 1 in 107"]);
        assert_eq!(other(&mut bench, end(4)), [""; 0]);
        assert_eq!(upf(&mut bench, packet(3, 2)), ["third gets 2 in 107"]);
        assert_eq!(upf(&mut bench, end(3)), ["third gets end in 107"]);
    }

    /// Meanwhile, the core refuses to send packets in the new tunnel for good, so the session has its old one again.
    #[test]
    fn a_packet_waits_for_a_phone_that_rests_whatever_its_tunnel_is() {
        let mut bench = with_session_on(connected_as(Config {
            rest_after: Some(Duration::from_secs(2)),
            ..config()
        }));
        let identity: STmsi = "004100000001".parse().unwrap();
        bench.amf(ngap::UeContextModificationRequest {
            amf_ue_id: amf_id(7),
            ran_ue_id: RanUeNgapId(0),
            ue_ambr: None,
            assistance: Some(ngap::InactiveAssistance {
                index: identity.into(),
                drx: None,
                periodic_update: ngap::PeriodicUpdate::Never,
                areas: vec!["999-70-000001".parse().unwrap()],
            }),
            reports: None,
        });
        let mut core = Core::default();
        add(&mut bench, OTHER_GNB);
        says(&mut bench, OTHER_GNB, with_two(1, vec![added(5, 5)]));
        uses_second(&mut bench, &mut core);
        let quiet = ActivityNotification {
            first_id: UeXnapId(1),
            second_id: THERE,
            activity: Some(Activity::Inactive),
        };
        says(&mut bench, OTHER_GNB, quiet);
        let done = bench.run_until(after(4));
        assert_eq!(brief(&done), ["other,  5:1/3", "other, stop"]);
        assert_eq!(other(&mut bench, packet(3, 1)), [""; 0]);
        core.refuses(&mut bench);
        for second in [5, 6] {
            core.refuses(&mut bench);
            core.note(&bench.run_until(after(second)));
        }
        let saved = serde_json::to_string(&bench.0).unwrap();
        let bench_of_other = Bench(serde_json::from_str(&saved).unwrap());
        let core_of_other = Core(core.0.clone());
        core.refuses(&mut bench);
        let present = |bench: &Bench| {
            let mut sessions = bench.gnb().data_sessions(PHONE);
            sessions.next().map(|(_, data)| data.downlink)
        };
        assert_eq!(present(&bench), Some(Teid(1)));
        let resume = Uplink::Resume {
            identity: rrc::InactiveRnti::new(1, 0),
            cause: ResumeCause::Called,
            code: None,
        };
        assert_eq!(brief(&bench.phone(PHONE, resume)), ["phone gets 1"]);

        // The same if the phone comes back at the third gNB, and the core refuses before that one says where.
        let (mut bench, mut core) = (bench_of_other, core_of_other);
        let identity = rrc::InactiveRnti::new(1, 0);
        let cell = cell_identity(GnbId::new(3, 24).unwrap());
        let key = key::KGnb::from_bytes(FIRST_KEY);
        let wants = RetrieveUeContextRequest {
            target_id: UeXnapId(40),
            phone: RestedPhone {
                identity,
                c_rnti: 1,
                pci: 3,
            },
            code: ResumeCode(*rrc::resume_code(&key, 1, cell, identity).as_bytes()),
            cell: AnyCell(cell),
        };
        let done = xn(&mut bench, THIRD_GNB, wants);
        assert!(
            done.contains(&Did::Reported(Event::RestingPhoneGone {
                phone: PHONE,
                to: THIRD_GNB
            })),
            "{done:?}"
        );
        core.refuses(&mut bench);
        let answer = done.iter().find_map(|did| match did {
            Did::ToGnb(_, xnap::Message::RetrieveUeContextResponse(it)) => Some(it.source_id),
            _ => None,
        });
        let sessions = vec![AddressForSession {
            session: session(5),
            forwarding: Some(Forwarding {
                flows: vec![flow(1, 9).id],
                downlink: Some(Tunnel {
                    address: TunnelAddress::V4([192, 0, 2, 3].into()),
                    teid: Teid(7),
                }),
            }),
        }];
        let indication = XnUAddressIndication {
            target_id: UeXnapId(40),
            source_id: answer.unwrap(),
            sessions,
        };
        assert_eq!(
            says(&mut bench, THIRD_GNB, indication),
            ["third gets 1 in 7"]
        );
    }

    /// The tunnel of a session at its second gNB can have the same number as one here.
    #[test]
    fn a_phone_that_goes_away_does_not_end_the_tunnel_of_another_one() {
        let mut bench = two_phones();
        let mut core = Core::default();
        add(&mut bench, OTHER_GNB);
        says(&mut bench, OTHER_GNB, with_two(1, vec![added(5, 2)]));
        uses_second(&mut bench, &mut core);
        core.answers(&mut bench);
        other_uses_third(&mut bench, 2, 7);
        assert_eq!(upf(&mut bench, packet(2, 1)), ["third gets 1 in 107"]);

        bench.phone(PHONE, Uplink::HearsBetter(THIRD_GNB));
        says(&mut bench, THIRD_GNB, ready(3));
        let release = UeContextRelease {
            source_id: UeXnapId(3),
            target_id: THERE,
        };
        says(&mut bench, THIRD_GNB, release);
        assert!(bench.gnb().data_sessions(PHONE).next().is_none());
        bench.run_until(after(10));
        assert_eq!(upf(&mut bench, packet(2, 1)), ["third gets 1 in 107"]);
    }

    /// The core sends to the tunnel 3 of the third gNB. That does not end the wait in the tunnel 3 here.
    #[test]
    fn a_phone_that_moves_does_not_end_the_wait_of_another_one() {
        let mut bench = two_phones();
        let mut others = other_uses_third(&mut bench, 1, 3);
        let mut core = Core::default();
        add(&mut bench, OTHER_GNB);
        says(&mut bench, OTHER_GNB, with_two(2, vec![added(5, 5)]));
        uses_second(&mut bench, &mut core);
        core.answers(&mut bench);
        let done = release(&mut bench, &mut core);
        assert_eq!(done[2..], ["core, send 5:1/3"]);
        says(&mut bench, OTHER_GNB, stopped_as(2));
        add(&mut bench, OTHER_GNB);
        says(&mut bench, OTHER_GNB, with_two(3, vec![added(5, 7)]));
        uses_second(&mut bench, &mut core);
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped_as(3));
        assert_eq!(others.answers(&mut bench), ["5 at third"]);
        assert_eq!(upf(&mut bench, packet(3, 1)), [""; 0]);
        assert_eq!(brief(&bench.run_until(after(5))), [""; 0]);
        assert_eq!(other(&mut bench, end(4)), ["other gets 1 in 107"]);
    }

    /// The core answers for a tunnel that the session does not have any more. The end marker of the second gNB is lost.
    #[test]
    fn packets_wait_for_a_second_in_an_old_tunnel_too() {
        let (mut bench, mut core) = third_after_release();
        release(&mut bench, &mut core);
        assert_eq!(core.answers(&mut bench)[..2], ["5 at own", "6 at own"]);
        assert_eq!(upf(&mut bench, packet(3, 1)), [""; 0]);
        assert_eq!(brief(&bench.run_until(after(1))), ["third gets 1 in 107"]);
    }

    /// The core sends the packets to the present tunnel, but does not say for long that they go to the third gNB.
    #[test]
    fn a_present_tunnel_does_not_end_soon() {
        let (mut bench, mut core) = third_after_release();
        assert_eq!(other(&mut bench, end(4)), [""; 0]);
        let done = core.answers(&mut bench);
        assert_eq!(done, ["5 at own", "6 at own", "core, send 5:2/7 6:2/8"]);
        bench.run_until(after(20));
        assert_eq!(upf(&mut bench, packet(3, 1)), ["third gets 1 in 107"]);
    }

    /// An end marker was lost, and the core did not hear yet that the packets come back.
    #[test]
    fn an_old_tunnel_waits_for_the_core() {
        let (mut bench, mut core) = shared();
        core.answers(&mut bench);
        bench.run_until(after(2));
        release(&mut bench, &mut core);
        bench.run_until(after(10));
        assert_eq!(upf(&mut bench, packet(1, 1)), ["other gets 1 in 105"]);
    }

    /// The second gNB hears late that a session has ended, when there is a new one with the same number
    /// already.
    #[test]
    fn packets_of_an_old_session_do_not_come_back_for_a_new_one() {
        let (mut bench, _) = moved();
        let command = Command::MoveSessions {
            phone: PHONE,
            to_second: vec![],
            to_first: vec![session(6)],
        };
        let done = operator(&mut bench, command);
        assert_eq!(done, ["other,  6:1/4", "other, change"]);
        bench.amf(common::release(&[5]));
        bench.amf(set_up(vec![good(5)]));
        let answer = SNodeModificationRequestAcknowledge {
            first_id: UeXnapId(1),
            second_id: THERE,
            changed: Some(Changed {
                released: vec![session(6)],
                ..Changed::default()
            }),
            not_changed: None,
            container: None,
            diagnostics: None,
        };
        let done = says(&mut bench, OTHER_GNB, answer);
        assert_eq!(done, ["core, send 6:1/3", "other, stop"]);
    }

    /// The core goes on to send the packets to the second gNB before, which passes them on through this one.
    #[test]
    fn the_core_does_not_send_packets_to_the_next_second_gnb() {
        let (mut bench, mut core) = moved();
        third_accepts(&mut bench);
        uses_second(&mut bench, &mut core);
        let done = core.refuses(&mut bench);
        let expected = [
            "5 refused",
            "6 refused",
            "third,  5:1/8 6:1/10",
            "third, stop",
            "core, send 5:1/7 6:1/9",
        ];
        assert_eq!(done, expected);
        assert_eq!(other(&mut bench, packet(4, 1)), ["third gets 1 in 107"]);
    }

    /// Nobody would get the packets here.
    #[test]
    fn packets_do_not_come_back_for_a_phone_that_is_gone() {
        let (mut bench, _) = moved();
        let done = brief(&bench.phone(PHONE, Uplink::Release));
        assert_eq!(done, ["other, stop"]);

        let (mut bench, _) = moved();
        let done = bench.amf(ngap::UeContextReleaseCommand {
            ue_ids: ngap::UeNgapIds::Pair {
                amf: amf_id(7),
                ran: RanUeNgapId(0),
            },
            cause: Some(ngap::Cause::Nas(ngap::CauseNas::NormalRelease)),
        });
        assert_eq!(brief(&done), ["other, stop"]);
    }

    /// The second gNB still has the old one, because it is busy.
    #[test]
    fn a_new_session_is_not_where_the_old_one_was() {
        let (mut bench, mut core) = shared();
        let command = Command::MoveSessions {
            phone: PHONE,
            to_second: vec![],
            to_first: vec![session(6)],
        };
        operator(&mut bench, command);
        bench.amf(common::release(&[5]));
        bench.amf(set_up(vec![good(5)]));
        let done = core.answers(&mut bench);
        assert_eq!(done, ["5 at other", "6 at other", "core, send 5:1/5"]);
    }

    /// Both want it at the same time. The second gNB waits for the core anyway.
    #[test]
    fn a_second_gnb_that_stops_by_itself_waits_too() {
        let (mut bench, mut core) = moved();
        release(&mut bench, &mut core);
        let stops = SNodeReleaseRequired {
            first_id: UeXnapId(1),
            second_id: THERE,
            cause: Some(Cause::RadioNetwork(CauseRadioNetwork::Unspecified)),
        };
        assert_eq!(says(&mut bench, OTHER_GNB, stops), ["other, stop,"]);
        let done = core.answers(&mut bench);
        assert_eq!(done, ["5 at own", "6 at own", "other, forget"]);
    }

    /// The second gNB has stopped and waits until nothing has to come from there.
    #[test]
    fn a_gnb_that_stopped_can_go_when_the_phone_is_gone() {
        let (mut bench, mut core) = moved();
        release(&mut bench, &mut core);
        says(&mut bench, OTHER_GNB, stopped());
        let done = brief(&bench.phone(PHONE, Uplink::Release));
        assert_eq!(done, ["other, forget"]);
        // The gNB does not wait for the core any more.
        let state = serde_json::to_string(&bench.0).unwrap();
        assert!(!state.contains(r#""Paths""#), "{state}");
    }

    /// The core ends a session, and the phone opens another one with the same number.
    #[test]
    fn a_new_session_has_nothing_of_an_old_one() {
        let (mut bench, mut core) = moved();
        bench.amf(common::release(&[5]));
        let answer = |changed| SNodeModificationRequestAcknowledge {
            first_id: UeXnapId(1),
            second_id: THERE,
            changed: Some(changed),
            not_changed: None,
            container: None,
            diagnostics: None,
        };
        let released = Changed {
            released: vec![session(5)],
            ..Changed::default()
        };
        assert_eq!(says(&mut bench, OTHER_GNB, answer(released)), [""; 0]);
        bench.amf(set_up(vec![good(5)]));
        let command = Command::MoveSessions {
            phone: PHONE,
            to_second: vec![session(5)],
            to_first: vec![],
        };
        operator(&mut bench, command);
        let changed = Changed {
            added: vec![added(5, 9)],
            ..Changed::default()
        };
        let done = xn(&mut bench, OTHER_GNB, answer(changed));
        core.note(&done);
        assert_eq!(brief(&done), ["core, send 5:2/9"]);
        assert_eq!(upf(&mut bench, packet(3, 1)), ["other gets 1 in 109"]);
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
        assert_eq!(starts_anew(bench, OTHER_GNB, 2), [""; 0]);
    }

    /// The other gNB with this number.
    fn starts_anew(bench: &mut Bench, from: NodeId, number: u32) -> Vec<String> {
        let (gnb, tracking_areas, amf_regions) = about(number);
        let anew = XnSetupRequest {
            gnb,
            tracking_areas,
            amf_regions,
        };
        says(bench, from, anew)
    }

    /// The phone was not at the third gNB yet, but has been told to leave the second one. That one sends back
    /// what it still gets.
    #[test]
    fn packets_come_back_if_the_next_second_gnb_starts_anew() {
        let (mut bench, _) = shared();
        third_accepts(&mut bench);
        let done = starts_anew(&mut bench, THIRD_GNB, 3);
        assert_eq!(done, ["other, replaced, 5:1/4 6:1/6"]);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["other gets 1 in 105"]);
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
            target_id: FIRST,
            source_id: HERE,
            sessions: wanted(sessions)
                .into_iter()
                .map(|it| AddressForSession {
                    session: it.session,
                    forwarding: Some(it.forwarding),
                })
                .collect(),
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

    /// The core was never asked to send packets here. The first gNB says so in the tunnel of the UPF.
    #[test]
    fn the_first_gnb_speaks_for_the_upf() {
        let mut bench = expecting();
        arrives(&mut bench);
        says(&mut bench, OTHER_GNB, where_to(&[5, 6]));
        says(&mut bench, OTHER_GNB, STOP);
        assert_eq!(other(&mut bench, packet(2, 1)), ["other gets 1 in 50"]);
        assert_eq!(other(&mut bench, end(2)), [""; 0]);
        assert_eq!(other(&mut bench, packet(1, 2)), ["lost, UnknownTunnel"]);
        assert_eq!(other(&mut bench, end(1)), ["other gets end in 50"]);
        // The two can overtake each other.
        assert_eq!(other(&mut bench, end(3)), [""; 0]);
        assert_eq!(other(&mut bench, packet(4, 3)), ["other gets 3 in 60"]);
        assert_eq!(other(&mut bench, end(4)), ["other gets end in 60"]);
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

    /// The first gNB says it only once, in the answer to something that this one does not wait for any more.
    #[test]
    fn the_addresses_count_whatever_the_gnb_waits_for() {
        let diagnostics = None;
        let (first_id, second_id) = (FIRST, HERE);
        let answers: [xnap::Message; 3] = [
            SNodeModificationConfirm {
                first_id,
                second_id,
                released: Some(AfterModification(wanted(&[5]))),
                diagnostics: diagnostics.clone(),
            }
            .into(),
            SNodeChangeConfirm {
                first_id,
                second_id,
                moved: Some(AfterChange::from(wanted(&[5]))),
                diagnostics: diagnostics.clone(),
            }
            .into(),
            SNodeReleaseConfirm {
                first_id,
                second_id,
                released: Some(AfterRelease(wanted(&[5]))),
                diagnostics,
            }
            .into(),
        ];
        for answer in answers {
            for is_over in [false, true] {
                let mut bench = serving();
                let command = Command::MoveSessions {
                    phone: PHONE,
                    to_second: vec![],
                    to_first: vec![session(5)],
                };
                operator(&mut bench, command);
                operator(&mut bench, Command::ReleaseSecond { phone: PHONE });
                if is_over {
                    says(&mut bench, OTHER_GNB, STOP);
                    says(&mut bench, OTHER_GNB, answer.clone());
                } else {
                    says(&mut bench, OTHER_GNB, answer.clone());
                    says(&mut bench, OTHER_GNB, STOP);
                }
                assert_eq!(
                    upf(&mut bench, packet(1, 1)),
                    ["other gets 1 in 50"],
                    "{answer:?}"
                );
            }
        }
    }

    /// The first gNB can say nothing about the packets of a session (TS 38.423 §9.3.4).
    #[test]
    fn a_session_without_an_address_hides_no_other() {
        let mut moved = AfterChange::from(wanted(&[5, 6]));
        moved.0[0].forwarding = None;
        let answer = SNodeChangeConfirm {
            first_id: FIRST,
            second_id: HERE,
            moved: Some(moved),
            diagnostics: None,
        };
        let mut bench = serving();
        let gnb = OTHER_GNB;
        operator(&mut bench, Command::ReplaceSecond { phone: PHONE, gnb });
        says(&mut bench, OTHER_GNB, answer);
        assert_eq!(upf(&mut bench, packet(1, 1)), ["phone gets 1"]);
        assert_eq!(upf(&mut bench, packet(3, 2)), ["other gets 2 in 60"]);
    }

    /// TS 37.340 §10.3.2.
    #[test]
    fn a_session_goes_back_alone() {
        let mut bench = serving();
        says(&mut bench, OTHER_GNB, where_to(&[5]));
        says(&mut bench, OTHER_GNB, change(&[5], &[]));
        let sessions = |bench: &Bench| {
            let sessions = bench.gnb().guest_sessions(PHONE);
            sessions.map(|(session, _)| session).collect::<Vec<_>>()
        };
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

    /// Then only the first gNB can get the packets to the phone, once it has said where. Until then, they wait here,
    /// and so does the end marker behind them.
    #[test]
    fn packets_go_back_if_the_phone_is_gone() {
        let mut bench = serving();
        bench.phone(PHONE, Uplink::Release);
        assert_eq!(upf(&mut bench, packet(1, 1)), [""; 0]);
        assert_eq!(upf(&mut bench, packet(3, 3)), [""; 0]);
        let confirm = |released| SNodeReleaseConfirm {
            first_id: FIRST,
            second_id: HERE,
            released,
            diagnostics: None,
        };
        let addresses = Some(AfterRelease(wanted(&[5])));
        let done = says(&mut bench, OTHER_GNB, confirm(addresses));
        assert_eq!(done, ["other gets 1 in 50"]);
        assert_eq!(upf(&mut bench, packet(1, 2)), ["other gets 2 in 50"]);
        // Nobody has said where this one should go, until all is over.
        let forget = UeContextRelease {
            source_id: HERE,
            target_id: FIRST,
        };
        let done = says(&mut bench, OTHER_GNB, forget);
        assert_eq!(done, ["lost, BetweenGnbs"]);
    }

    /// The same for what the first gNB has sent here before. Its end marker can come before it says where.
    #[test]
    fn packets_of_the_first_gnb_go_back_too() {
        let mut bench = expecting();
        arrives(&mut bench);
        bench.phone(PHONE, Uplink::Release);
        assert_eq!(other(&mut bench, packet(2, 1)), [""; 0]);
        assert_eq!(other(&mut bench, end(2)), [""; 0]);
        assert_eq!(upf(&mut bench, packet(1, 2)), [""; 0]);
        let done = says(&mut bench, OTHER_GNB, where_to(&[5]));
        assert_eq!(done, [""; 0]);
        let confirm = SNodeReleaseConfirm {
            first_id: FIRST,
            second_id: HERE,
            released: None,
            diagnostics: None,
        };
        let done = says(&mut bench, OTHER_GNB, confirm);
        assert_eq!(done, ["other gets 1 in 50", "other gets 2 in 50"]);
    }

    /// The first gNB wants only some flows, so the other packets go back in one of these.
    #[test]
    fn packets_go_back_in_a_flow_that_the_first_gnb_wants() {
        let mut bench = serving();
        bench.phone(PHONE, Uplink::Release);
        assert_eq!(upf(&mut bench, packet(1, 1)), [""; 0]);
        let mut addresses = wanted(&[5]);
        addresses[0].forwarding.flows = vec![flow(2, 9).id];
        let confirm = SNodeReleaseConfirm {
            first_id: FIRST,
            second_id: HERE,
            released: Some(AfterRelease(addresses)),
            diagnostics: None,
        };
        let done = says(&mut bench, OTHER_GNB, confirm);
        assert_eq!(done, ["other gets 1 in 50"]);
    }

    /// So many packets wait for the first gNB to say where it wants them, and not more.
    #[test]
    fn only_so_many_packets_wait_to_go_back() {
        let mut bench = serving();
        bench.phone(PHONE, Uplink::Release);
        for _ in 0..1024 {
            assert_eq!(upf(&mut bench, packet(1, 1)), [""; 0]);
        }
        assert_eq!(upf(&mut bench, packet(1, 1)), ["lost, BetweenGnbs"]);
    }

    /// The phone went to another first gNB while they waited for their turn in the cell.
    #[test]
    fn packets_that_a_phone_did_not_get_go_back() {
        let mut bench = serving();
        says(&mut bench, OTHER_GNB, where_to(&[5]));
        says(&mut bench, OTHER_GNB, STOP);
        let not_sent = |bench: &mut Bench, number| {
            let data = Downlink::Data {
                session: session(number),
                flow: flow(1, 9).id,
                packet: IpPacket {
                    octets: vec![number],
                    stands_for: None,
                    departure: None,
                },
            };
            brief(&bench.send(PHONE, Message::NotSent(data)))
        };
        assert_eq!(not_sent(&mut bench, 5), ["other gets 5 in 50"]);
        assert_eq!(not_sent(&mut bench, 6), ["lost, NotSent"]);
    }

    fn sessions(bench: &Bench) -> Vec<u8> {
        let sessions = bench.gnb().guest_sessions(PHONE);
        sessions.map(|(session, _)| session.get()).collect()
    }

    /// Each session stays for as long after it went back, whatever happens to others.
    #[test]
    fn sessions_go_back_one_after_the_other() {
        let mut bench = connected();
        let all = [5, 6, 7].map(guest_session);
        says(&mut bench, OTHER_GNB, guest_request(all.into()));
        arrives(&mut bench);
        says(&mut bench, OTHER_GNB, change(&[5], &[]));
        bench.run_until(after(10));
        // This one is not here.
        let mut other_bench = copy(&bench);
        says(&mut other_bench, OTHER_GNB, change(&[9], &[]));
        other_bench.run_until(after(15));
        assert!(!sends(&mut other_bench, 5));

        says(&mut bench, OTHER_GNB, change(&[6], &[]));
        bench.run_until(after(24));
        assert!(sends(&mut bench, 6));
        bench.run_until(after(25));
        assert!(!sends(&mut bench, 6));
        assert_eq!(sessions(&bench), [7]);
    }

    fn copy(bench: &Bench) -> Bench {
        Bench(serde_json::from_str(&serde_json::to_string(&bench.0).unwrap()).unwrap())
    }

    /// The first gNB serves it, so nobody changes it here.
    #[test]
    fn a_session_that_went_back_does_not_change() {
        let mut bench = serving();
        says(&mut bench, OTHER_GNB, change(&[5], &[]));
        let mut request = change(&[], &[]);
        request.change.as_mut().unwrap().to_change = vec![SessionToChange {
            session: session(5),
            ambr: None,
            uplink: None,
            flows: vec![flow(1, 8)],
            released: vec![],
        }];
        let done = xn(&mut bench, OTHER_GNB, request);
        let is_refused = |did: &Did| {
            matches!(
                did,
                Did::ToGnb(_, xnap::Message::SNodeModificationRequestReject(_))
            )
        };
        assert!(done.iter().any(is_refused), "{done:?}");
        let done = bench.send(
            GNB,
            Message::Command(Command::MoveSessions {
                phone: PHONE,
                to_second: vec![],
                to_first: vec![session(5)],
            }),
        );
        let ignored = Did::Reported(Event::CommandIgnored { phone: PHONE });
        assert_eq!(done, [ignored]);
    }

    /// Nothing of it stays here, also no timer.
    #[test]
    fn nothing_is_left_of_a_guest() {
        let mut bench = serving();
        upf(&mut bench, end(1));
        says(&mut bench, OTHER_GNB, change(&[5], &[]));
        says(&mut bench, OTHER_GNB, STOP);
        says(&mut bench, OTHER_GNB, FORGET);
        let state = serde_json::to_string(&bench.0).unwrap();
        for timer in ["Guest", "GuestSessions"] {
            assert!(!state.contains(&format!("\"{timer}\"")), "{state}");
        }
        assert!(state.contains(r#""ended":[]"#), "{state}");
    }

    /// The first gNB asks for the same session again, but does not offer its packets any more.
    #[test]
    fn a_first_gnb_that_offers_no_packets_gets_no_tunnel_for_them() {
        let mut bench = expecting();
        arrives(&mut bench);
        let done = xn(&mut bench, OTHER_GNB, change(&[], &[5]));
        let Did::ToGnb(_, xnap::Message::SNodeModificationRequestAcknowledge(answer)) = &done[0]
        else {
            panic!("{done:?}");
        };
        let added = &answer.changed.as_ref().unwrap().added;
        assert_eq!(added[0].forwarding, None);
    }

    /// The phone never came, so the packets that wait for it go back too.
    #[test]
    fn packets_go_back_if_the_phone_never_came() {
        let mut bench = expecting();
        assert_eq!(other(&mut bench, packet(2, 1)), [""; 0]);
        says(&mut bench, OTHER_GNB, where_to(&[5, 6]));
        let done = says(&mut bench, OTHER_GNB, STOP);
        assert_eq!(done, ["other gets 1 in 50"]);
    }

    /// A copy of the request changes nothing, so the gNB does not wait longer.
    #[test]
    fn the_first_gnb_says_twice_that_it_is_over() {
        let mut bench = serving();
        says(&mut bench, OTHER_GNB, STOP);
        bench.run_until(after(10));
        says(&mut bench, OTHER_GNB, STOP);
        bench.run_until(after(39));
        assert_eq!(bench.gnb().known_guests(), 1);
        bench.run_until(after(40));
        assert_eq!(bench.gnb().known_guests(), 0);
    }

    /// The first gNB has not said yet that this one may forget the phone.
    #[test]
    fn a_phone_comes_back_soon() {
        let mut bench = serving();
        let key = key::KGnb::from_bytes(GUEST_KEY);
        let release = Did::ToPhone(PHONE, Downlink::Release);
        // It is here, and somebody else may say so.
        let done = bench.phone(PHONE, arrive_with(2, &key));
        assert!(!done.contains(&release), "{done:?}");
        says(&mut bench, OTHER_GNB, STOP);
        // Now it is not, and too early.
        let done = bench.phone(PHONE, arrive_with(2, &key));
        assert!(done.contains(&release), "{done:?}");
        let again = SNodeAdditionRequest {
            first_id: UeXnapId(10),
            ..guest_request(vec![guest_session(5)])
        };
        says(&mut bench, OTHER_GNB, again);
        let done = bench.phone(PHONE, arrive_with(2, &key));
        assert!(
            done.contains(&Did::ToPhone(PHONE, Downlink::Arrived)),
            "{done:?}"
        );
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
