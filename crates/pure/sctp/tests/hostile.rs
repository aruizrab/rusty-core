//! Packets that no well-behaved peer sends, and those that belong to nobody.

mod common;

use std::net::IpAddr;
use std::time::Duration;

use rand_chacha::ChaCha8Rng;
use rand_core::SeedableRng;

use common::{
    AMF_PORT, FIRST, GNB_PORT, Host, Script, TAG, chunks, init, ip, message, millis, names,
};
use rusty_core_sctp::packet::cause;
use rusty_core_sctp::packet::{Builder, Chunk, Data, Init, Packet, Parameter, ParameterKind, Sack};
use rusty_core_sctp::{
    CloseReason, Config, ConnectError, Ctx, Datagram, Endpoint, Event, InvalidConfig,
};

/// A whole message.
fn data(number: u32, sequence: u16, payload: &[u8]) -> Data<'_> {
    Data {
        immediate: false,
        unordered: false,
        begins: true,
        ends: true,
        number,
        stream: 0,
        sequence,
        protocol: common::NGAP,
        payload,
    }
}

fn sack(cumulative: u32, window: u32, runs: &[(u16, u16)]) -> Chunk<'static> {
    Chunk::Sack(Sack {
        cumulative,
        window,
        runs: runs.to_vec(),
        duplicates: Vec::new(),
    })
}

/// The first cause of the first ABORT or ERROR.
fn first_cause(answer: &[Datagram]) -> Option<u16> {
    chunks(answer).find_map(|chunk| match chunk {
        Chunk::Abort { causes, .. } | Chunk::Error { causes } => {
            cause::list(causes).next().map(|(code, _)| code)
        }
        _ => None,
    })
}

fn addresses(list: &[&str]) -> Vec<u8> {
    let mut parameters = Vec::new();
    for address in list {
        Parameter::write_address(&mut parameters, ip(address));
    }
    parameters
}

#[test]
fn a_flood_of_init_leaves_no_trace() {
    let mut script = Script::new(Config::default());
    let before = script.amf.saved();
    for i in 0..5000_u32 {
        script.from = std::net::Ipv4Addr::from_bits(0x0A00_0000 + i).into();
        script.cookie(&Init {
            tag: i + 1,
            ..init(&[])
        });
    }
    assert_eq!(script.amf.saved(), before);
    assert_eq!(script.amf.endpoint.next_timeout(), None);
}

#[test]
fn only_a_genuine_cookie_opens_an_association() {
    let mut script = Script::new(Config::default());
    let cookie = script.cookie(&init(&[]));
    for i in 0..cookie.len() {
        let mut changed = cookie.clone();
        changed[i] ^= 0x10;
        assert_eq!(names(&script.send(&[Chunk::CookieEcho(&changed)])), [""; 0]);
    }
    let tag = script.amf_tag;
    let echo = [Chunk::CookieEcho(&cookie)];
    assert_eq!(names(&script.send_with_tag(tag + 1, &echo)), [""; 0]);
    let packet = Builder::new(GNB_PORT + 1, AMF_PORT, tag).with(&echo[0]);
    assert_eq!(names(&script.send_octets(&packet.finish())), [""; 0]);
    assert_eq!(script.amf.events, []);
    assert_eq!(names(&script.send(&echo)), ["COOKIE ACK"]);
    assert!(script.amf.opened().is_some());
}

#[test]
fn a_cookie_expires_unless_it_was_already_used() {
    let mut script = Script::new(Config::default());
    let old = script.cookie(&init(&[]));
    script.wait(Duration::from_mins(1) + millis(1));
    let answer = script.send(&[Chunk::CookieEcho(&old)]);
    assert_eq!(first_cause(&answer), Some(3)); // RFC 9260 §3.3.10.3.
    assert_eq!(script.amf.events, []);

    let mut script = Script::new(Config::default());
    let used = script.cookie(&init(&[]));
    script.send(&[Chunk::CookieEcho(&used)]);
    script.now = script.now.after(Duration::from_mins(2));
    let answer = script.send(&[Chunk::CookieEcho(&used)]);
    assert_eq!(names(&answer), ["COOKIE ACK"]);
    assert_eq!(script.amf.events.len(), 1);
}

#[test]
fn data_can_come_with_the_cookie() {
    let mut script = Script::new(Config::default());
    let cookie = script.cookie(&init(&[]));
    let first = Chunk::Data(data(FIRST, 0, b"hello"));
    let answer = script.send(&[Chunk::CookieEcho(&cookie), first]);
    assert_eq!(names(&answer), ["COOKIE ACK", "SACK"]);
    assert_eq!(script.amf.messages(), [message(0, b"hello")]);
}

#[test]
fn an_init_without_what_it_needs_is_refused() {
    let refused = [
        Init {
            window: 1499,
            ..init(&[])
        },
        Init {
            outbound_streams: 0,
            ..init(&[])
        },
        Init {
            inbound_streams: 0,
            ..init(&[])
        },
        init(&[0, 11, 0, 8, b'a', b'm', b'f', 0]), // A host name.
    ];
    for (init, cause) in refused.into_iter().zip([7, 7, 7, 5]) {
        let mut script = Script::new(Config::default());
        let answer = script.send(&[Chunk::Init(init)]);
        assert_eq!(names(&answer), ["ABORT"]);
        assert_eq!(first_cause(&answer), Some(cause));
        let packet = Packet::decode(&answer[0].octets).unwrap();
        assert_eq!(packet.verification_tag, TAG);
    }
}

#[test]
fn an_init_that_breaks_the_rules_of_tags_gets_no_answer() {
    let mut script = Script::new(Config::default());
    let good = Chunk::Init(init(&[]));
    let no_tag = Chunk::Init(Init {
        tag: 0,
        ..init(&[])
    });
    assert_eq!(names(&script.send(&[no_tag])), [""; 0]);
    assert_eq!(
        names(&script.send_with_tag(1, std::slice::from_ref(&good))),
        [""; 0]
    );
    assert_eq!(names(&script.send(&[good, Chunk::CookieAck])), [""; 0]);
    assert_eq!(names(&script.send(&[Chunk::ShutdownAck])), [""; 0]);
}

#[test]
fn an_endpoint_that_accepts_nobody_or_is_full_refuses() {
    let mut script = Script::new(Config {
        accepts: false,
        ..Config::default()
    });
    assert_eq!(names(&script.send(&[Chunk::Init(init(&[]))])), ["ABORT"]);

    let mut script = Script::open(Config {
        max_associations: 1,
        ..Config::default()
    });
    script.from = ip("192.0.2.3");
    let cookie = script.cookie(&init(&[]));
    let answer = script.send(&[Chunk::CookieEcho(&cookie)]);
    assert_eq!(names(&answer), ["ABORT"]);
    assert_eq!(first_cause(&answer), Some(4)); // RFC 9260 §3.3.10.4.
}

#[test]
fn unknown_parameters_are_reported_as_their_type_asks() {
    // The two highest bits of a type say whether to go on, and whether to report it
    // (RFC 9260 §3.2.1).
    let unknown = |kind: u8| [kind, 0x77, 0, 5, 1, 0, 0, 0];
    for (kind, goes_on, reports) in [
        (0x00, false, false),
        (0x40, false, true),
        (0x80, true, false),
        (0xC0, true, true),
    ] {
        let mut script = Script::new(Config::default());
        let parameters = [&unknown(kind)[..], &unknown(0xC1)].concat();
        let answer = script.send(&[Chunk::Init(init(&parameters))]);
        let Some(Chunk::InitAck(init_ack)) = chunks(&answer).next() else {
            panic!()
        };
        // Reports have type 8.
        let reported: Vec<_> = Parameter::list(init_ack.parameters)
            .filter(|parameter| parameter.whole[..2] == [0, 8])
            .map(|parameter| parameter.whole[4])
            .collect();
        let expected = [(reports, kind), (goes_on, 0xC1)];
        let expected = expected.iter().filter(|(is_there, _)| *is_there);
        assert_eq!(
            reported,
            expected.map(|(_, kind)| *kind).collect::<Vec<_>>()
        );
    }
}

#[test]
fn unknown_chunks_are_reported_as_their_type_asks() {
    for (kind, goes_on, reports) in [
        (0x3E, false, false),
        (0x7E, false, true),
        (0xBE, true, false),
        (0xFE, true, true),
    ] {
        let mut script = Script::open(Config::default());
        let whole = &[kind, 0, 0, 5, 1];
        let answer = script.send(&[
            Chunk::Unknown { kind, whole },
            Chunk::Heartbeat(&[0, 1, 0, 4]),
        ]);
        let expected = [(reports, "ERROR"), (goes_on, "HEARTBEAT ACK")];
        let expected = expected.iter().filter(|(is_there, _)| *is_there);
        let expected: Vec<_> = expected.map(|(_, name)| *name).collect();
        assert_eq!(names(&answer), expected);
    }
}

#[test]
fn strangers_get_the_answers_of_the_standard() {
    // RFC 9260 §8.4.
    let stale = [0, 3, 0, 8, 0, 0, 0, 0];

    let cases: [(Chunk<'_>, &[&str]); 9] = [
        (Chunk::Data(data(1, 0, b"x")), &["ABORT"]),
        (sack(1, 1, &[]), &["ABORT"]),
        (Chunk::Heartbeat(&[]), &["ABORT"]),
        (Chunk::ShutdownAck, &["SHUTDOWN COMPLETE"]),
        (Chunk::ShutdownComplete { reflected: false }, &[]),
        (
            Chunk::Abort {
                reflected: false,
                causes: &[],
            },
            &[],
        ),
        (Chunk::CookieAck, &[]),
        (Chunk::Error { causes: &stale }, &[]),
        (Chunk::Error { causes: &[] }, &["ABORT"]),
    ];
    for (chunk, expected) in cases {
        let mut script = Script::new(Config::default());
        let answer = script.send_with_tag(77, std::slice::from_ref(&chunk));
        assert_eq!(names(&answer), expected, "{chunk:?}");
        for datagram in &answer {
            let packet = Packet::decode(&datagram.octets).unwrap();
            assert_eq!(packet.verification_tag, 77);
            assert!(packet.chunks().all(|chunk| matches!(
                chunk,
                Chunk::Abort {
                    reflected: true,
                    ..
                } | Chunk::ShutdownComplete { reflected: true }
            )));
        }
    }
}

#[test]
fn a_packet_with_a_wrong_tag_changes_nothing() {
    let mut script = Script::open(Config::default());
    let before = script.amf.saved();
    let wrong = script.amf_tag ^ 1;
    for chunk in [
        Chunk::Abort {
            reflected: false,
            causes: &[],
        },
        Chunk::Abort {
            reflected: true,
            causes: &[],
        },
        Chunk::Data(data(FIRST, 0, b"x")),
        Chunk::Shutdown { cumulative: 0 },
    ] {
        assert_eq!(names(&script.send_with_tag(wrong, &[chunk])), [""; 0]);
    }
    // Reflected means the peer's own tag, and only then (RFC 9260 §8.5.1).
    let reflected = [Chunk::Abort {
        reflected: true,
        causes: &[],
    }];
    assert_eq!(names(&script.send(&reflected)), [""; 0]);
    assert_eq!(script.amf.saved(), before);
    script.send_with_tag(TAG, &reflected);
    assert!(script.amf.closed().is_some());
}

#[test]
fn damaged_packets_and_those_for_others_are_ignored() {
    let mut script = Script::open(Config::default());
    let before = script.amf.saved();
    let packet = |to| Builder::new(GNB_PORT, to, script.amf_tag).with(&Chunk::Heartbeat(&[]));
    let good = packet(AMF_PORT).finish();
    let other_port = packet(AMF_PORT + 1).finish();
    for i in 0..good.len() {
        let mut damaged = good.clone();
        damaged[i] ^= 4;
        assert_eq!(names(&script.send_octets(&damaged)), [""; 0]);
        assert_eq!(names(&script.send_octets(&good[..i])), [""; 0]);
    }
    assert_eq!(names(&script.send_octets(&other_port)), [""; 0]);
    script.to = ip("192.0.2.9");
    assert_eq!(names(&script.send_octets(&good)), [""; 0]);
    script.to = ip("192.0.2.2");
    script.from = ip("224.0.0.1");
    assert_eq!(names(&script.send_octets(&good)), [""; 0]);
    assert_eq!(script.amf.saved(), before);
}

#[test]
fn a_peer_that_breaks_the_protocol_is_cut_off() {
    let part = |number, begins, ends, sequence| {
        Chunk::Data(Data {
            begins,
            ends,
            ..data(number, sequence, b"x")
        })
    };
    let whole = |number, sequence| part(number, true, true, sequence);
    let cases: [(&str, Vec<Chunk<'_>>, u16); 10] = [
        ("no data", vec![Chunk::Data(data(FIRST, 0, b""))], 9),
        ("no beginning", vec![part(FIRST, false, true, 0)], 13),
        (
            "two beginnings",
            vec![part(FIRST, true, false, 0), part(FIRST + 1, true, false, 0)],
            13,
        ),
        (
            "a message within another",
            vec![part(FIRST, true, false, 0), whole(FIRST + 1, 1)],
            13,
        ),
        (
            "parts of two messages",
            vec![part(FIRST, true, false, 0), part(FIRST + 1, false, true, 1)],
            13,
        ),
        ("a message is left out", vec![whole(FIRST, 1)], 13),
        (
            "a number twice",
            vec![whole(FIRST, 0), whole(FIRST + 1, 0)],
            13,
        ),
        (
            "two early ones",
            vec![whole(FIRST + 1, 1), whole(FIRST + 2, 1)],
            13,
        ),
        ("acknowledges the future", vec![sack(FIRST, 9999, &[])], 13),
        ("runs of nothing", vec![sack(0, 9999, &[(2, 2)])], 13),
    ];
    for (name, chunks, cause) in cases {
        let mut script = Script::open(Config::default());
        let nothing_sent = script.amf_first.wrapping_sub(1);
        let chunks: Vec<_> = chunks
            .into_iter()
            .map(|chunk| match chunk {
                Chunk::Sack(it) if it.cumulative == FIRST => {
                    sack(nothing_sent.wrapping_add(1), it.window, &it.runs)
                }
                Chunk::Sack(it) => sack(nothing_sent, it.window, &it.runs),
                other => other,
            })
            .collect();
        let answer = script.send(&chunks);
        assert_eq!(names(&answer), ["ABORT"], "{name}");
        assert_eq!(first_cause(&answer), Some(cause), "{name}");
        assert_eq!(
            script.amf.closed(),
            Some(CloseReason::BrokenByPeer),
            "{name}"
        );
        assert_eq!(script.amf.endpoint.next_timeout(), None, "{name}");
    }
}

#[test]
fn a_message_that_is_too_long_ends_the_association() {
    let mut script = Script::open(Config {
        max_message: 2000,
        ..Config::default()
    });
    let part = |i: u16| Data {
        begins: i == 0,
        ends: false,
        ..data(FIRST + u32::from(i), 0, &[1; 1000])
    };
    script.send(&[Chunk::Data(part(0)), Chunk::Data(part(1))]);
    assert_eq!(script.amf.closed(), None);
    let answer = script.send(&[Chunk::Data(part(2))]);
    assert_eq!(first_cause(&answer), Some(4));
    assert_eq!(script.amf.closed(), Some(CloseReason::BrokenByPeer));
}

#[test]
fn a_single_chunk_can_be_too_long_as_well() {
    let config = Config {
        max_message: 100,
        ..Config::default()
    };
    let mut script = Script::open(config);
    let answer = script.send(&[
        Chunk::Data(data(FIRST, 0, &[1; 100])),
        Chunk::Data(data(FIRST + 1, 1, &[1; 101])),
    ]);
    assert_eq!(first_cause(&answer), Some(4));
    assert_eq!(script.amf.messages().len(), 1);
    assert_eq!(script.amf.closed(), Some(CloseReason::BrokenByPeer));
}

#[test]
fn a_packet_full_of_questions_gets_few_answers() {
    let mut script = Script::open(Config::default());
    let whole = &[0xFE, 0, 0, 4];
    let wrong = Data {
        stream: 99,
        ..data(FIRST, 0, b"x")
    };
    for chunk in [
        Chunk::Heartbeat(&[]),
        Chunk::Unknown { kind: 0xFE, whole },
        Chunk::Data(wrong),
    ] {
        assert!(script.send(&vec![chunk; 1000]).len() <= 5);
    }
}

#[test]
fn a_packet_full_of_goodbyes_gets_few_answers() {
    let mut script = Script::open(Config::default());
    let cumulative = script.amf_first.wrapping_sub(1);
    let goodbyes = vec![Chunk::Shutdown { cumulative }; 1000];
    let answer = script.send(&goodbyes);
    assert_eq!(names(&answer[..1]), ["SHUTDOWN ACK"]);
    assert!(answer.len() <= 5);
    assert!(script.send(&goodbyes).len() <= 5);
}

#[test]
fn a_peer_that_keeps_saying_goodbye_is_given_up() {
    let mut script = Script::open(Config::default());
    let cumulative = script.amf_first.wrapping_sub(1);
    // More often than the timer for SHUTDOWN ACK (RFC 9260 §9.2) goes off.
    for _ in 0..2_000 {
        let answer = script.send(&[Chunk::Shutdown { cumulative }]);
        assert_eq!(names(&answer), ["SHUTDOWN ACK"]);
        script.wait(millis(500));
        if script.amf.closed().is_some() {
            break;
        }
    }
    assert_eq!(script.amf.closed(), Some(CloseReason::Unreachable));
}

#[test]
fn only_one_acknowledgement_of_a_packet_counts() {
    let mut script = Script::open(Config::default());
    let id = script.amf.opened().unwrap();
    for text in [b"a", b"b"] {
        let sent = script
            .amf
            .call(script.now, |amf, ctx| amf.send(id, message(0, text), ctx));
        sent.0.unwrap();
    }
    let first = script.amf_first;
    // The second one breaks the protocol, which would end the association.
    let never_sent = sack(first.wrapping_add(100), 100_000, &[]);
    script.send(&[sack(first, 100_000, &[]), never_sent.clone()]);
    assert_eq!(script.amf.closed(), None);
    script.send(&[never_sent]);
    assert_eq!(script.amf.closed(), Some(CloseReason::BrokenByPeer));
}

#[test]
fn a_peer_can_take_back_what_it_acknowledged_far_behind() {
    let mut script = Script::open(Config::default());
    let id = script.amf.opened().unwrap();
    for _ in 0..4 {
        let sent = script
            .amf
            .call(script.now, |amf, ctx| amf.send(id, message(0, b"x"), ctx));
        sent.0.unwrap();
    }
    let before = script.amf_first.wrapping_sub(1);
    script.send(&[sack(before, 100_000, &[(2, 2), (4, 4)])]);
    // The run ends before the fourth, which is now missing again (RFC 9260 §6.2.1).
    script.send(&[sack(before, 100_000, &[(2, 2)])]);
    let repeated = script.wait(Duration::from_secs(2));
    let numbers: Vec<_> = chunks(&repeated)
        .filter_map(|chunk| match chunk {
            Chunk::Data(data) => Some(data.number.wrapping_sub(before)),
            _ => None,
        })
        .collect();
    assert!([1, 3, 4].iter().all(|number| numbers.contains(number)));
    assert!(!numbers.contains(&2));
}

/// Fails only where a `usize` has 32 bits, so CI runs these tests for such a target too.
#[test]
fn the_window_of_a_peer_can_have_32_bits() {
    let mut script = Script::open(Config::default());
    let id = script.amf.opened().unwrap();
    for text in [&[7; 100][..], b"y"] {
        let sent = script
            .amf
            .call(script.now, |amf, ctx| amf.send(id, message(0, text), ctx));
        sent.0.unwrap();
    }
    let before = script.amf_first.wrapping_sub(1);
    // The last one takes the first message back, which then counts as lost.
    for run in [(1, 1), (2, 2), (1, 1), (2, 2)] {
        script.send(&[sack(before, u32::MAX, &[run])]);
    }
    assert_eq!(script.amf.closed(), None);
}

#[test]
fn a_peer_cannot_make_us_store_more_than_the_window() {
    let config = Config {
        receive_window: 10_000,
        max_message: 5_000,
        ..Config::default()
    };
    let mut script = Script::open(config);
    let mut last = 0;
    // The first chunk never comes. All others belong to messages that have to wait.
    for i in 1..500_u16 {
        let next = data(FIRST + u32::from(i), i, &[1; 100]);
        let answer = script.send(&[Chunk::Data(next)]);
        let Some(Chunk::Sack(sack)) = chunks(&answer).next() else {
            panic!()
        };
        assert_eq!(sack.cumulative, FIRST - 1);
        let [(1.., end)] = sack.runs[..] else {
            panic!("{:?}", sack.runs)
        };
        last = end;
    }
    // 164 octets each, with overhead.
    assert_eq!(last, 1 + 10_000 / 164);
    // What fills the gap is still accepted, and everything else after it.
    script.send(&[Chunk::Data(data(FIRST, 0, &[1; 100]))]);
    assert_eq!(script.amf.messages().len(), usize::from(last));
    script.send(&[Chunk::Data(data(FIRST + u32::from(last), last, b"x"))]);
    assert_eq!(script.amf.messages().len(), usize::from(last) + 1);
}

#[test]
fn a_stream_that_does_not_exist_is_reported_and_the_rest_goes_on() {
    let mut script = Script::open(Config::default());
    let wrong = Data {
        stream: 16,
        ..data(FIRST, 0, b"x")
    };
    let answer = script.send(&[
        Chunk::Data(wrong),
        Chunk::Data(data(FIRST + 1, 0, b"right")),
    ]);
    assert_eq!(names(&answer), ["ERROR", "SACK"]);
    assert_eq!(first_cause(&answer), Some(1));
    assert_eq!(script.amf.messages(), [message(0, b"right")]);
}

#[test]
fn acknowledgements_wait_for_a_second_packet_or_a_moment() {
    let mut script = Script::open(Config::default());
    let send = |script: &mut Script, i: u16| {
        let number = FIRST + u32::from(i);
        names(&script.send(&[Chunk::Data(data(number, i, b"x"))])).len()
    };
    assert_eq!(send(&mut script, 0), 1, "the first one, at once");
    assert_eq!(send(&mut script, 1), 0);
    assert_eq!(send(&mut script, 2), 1);
    assert_eq!(send(&mut script, 3), 0);
    assert_eq!(names(&script.wait(millis(199))), [""; 0]);
    assert_eq!(names(&script.wait(millis(1))), ["SACK"]);
    assert_eq!(send(&mut script, 5), 1, "there is a gap");
    assert_eq!(send(&mut script, 4), 1, "the gap is filled");
    assert_eq!(send(&mut script, 4), 1, "it came twice");
    let number = FIRST + 6;
    let now = Data {
        immediate: true,
        ..data(number, 6, b"x")
    };
    assert_eq!(names(&script.send(&[Chunk::Data(now)])), ["SACK"]);
}

#[test]
fn a_peer_without_room_is_tested_until_it_has_some() {
    // Hardly any heartbeat, whose answer would hide that the tests count as failures.
    let mut script = Script::open(Config {
        heartbeat_interval: Duration::from_hours(3),
        ..Config::default()
    });
    let id = script.amf.opened().unwrap();
    let send = |script: &mut Script, payload: &[u8]| {
        let next = message(0, payload);
        let call = script
            .amf
            .call(script.now, |amf, ctx| amf.send(id, next, ctx));
        call.0.unwrap();
        names(&call.1).len()
    };
    let first = script.amf_first;
    assert_eq!(send(&mut script, &[1; 1000]), 1);
    assert_eq!(names(&script.send(&[sack(first, 0, &[])])), [""; 0]);
    // One goes out to test the window, the other waits.
    assert_eq!(send(&mut script, &[2; 1000]), 1);
    assert_eq!(send(&mut script, &[3; 1000]), 0);
    // The peer throws it away, but it is alive, so it is tested for as long as it takes.
    for _ in 0..200 {
        let repeated = script.wait(Duration::from_mins(1));
        for chunk in chunks(&repeated) {
            match chunk {
                Chunk::Data(it) => assert_eq!(it.number, first.wrapping_add(1)),
                Chunk::Heartbeat(info) => {
                    script.send(&[Chunk::HeartbeatAck(info)]);
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(names(&script.send(&[sack(first, 0, &[])])), [""; 0]);
    }
    assert_eq!(script.amf.closed(), None);
    assert_eq!(script.amf.path_changes(), []);
    let answer = script.send(&[sack(first.wrapping_add(1), 50_000, &[])]);
    assert_eq!(names(&answer), ["DATA"]);
}

/// Sends messages of 1,000 octets to the peer, and returns the number of the first.
fn send_to_peer(script: &mut Script, count: u8) -> u32 {
    let id = script.amf.opened().expect("it is open");
    for i in 0..count {
        let next = message(0, &[i; 1000]);
        let call = script
            .amf
            .call(script.now, |amf, ctx| amf.send(id, next, ctx));
        call.0.expect("there is room");
    }
    script.amf_first
}

/// The peer had room when we sent, but not when it arrived.
#[test]
fn a_peer_that_ran_out_of_room_is_tested_for_as_long_as_it_takes() {
    let mut script = Script::open(Config {
        heartbeat_interval: Duration::from_hours(10),
        ..Config::default()
    });
    let first = send_to_peer(&mut script, 2);
    script.send(&[sack(first, 0, &[])]);
    // Less and less often, up to once in a minute.
    let pauses = [1, 2, 4, 8, 16, 32].into_iter().chain([60; 200]);
    for seconds in pauses {
        assert_eq!(names(&script.wait(millis(seconds * 1000 - 1))), [""; 0]);
        assert_eq!(names(&script.wait(millis(1))), ["DATA"]);
        script.send(&[sack(first, 0, &[])]);
    }
    assert_eq!(script.amf.closed(), None);
    assert_eq!(script.amf.path_changes(), []);
}

/// Tests can go to several addresses at once, and the peer answers each.
#[test]
fn a_peer_without_room_is_tested_at_all_its_addresses() {
    let all = ["192.0.2.1", "198.51.100.1", "203.0.113.1"];
    // The usual heartbeats, or hardly any, whose answers would hide what counts as a failure.
    let usual = Config::default();
    let pauses = [usual.heartbeat_interval, Duration::from_hours(3)];
    let cases = pauses
        .iter()
        .flat_map(|&pause| [2, 3].map(|count| (pause, count)));
    for (heartbeat_interval, count) in cases {
        let mut parameters = Vec::new();
        for address in &all[..count] {
            Parameter::write_address(&mut parameters, ip(address));
        }
        let mut script = Script::new(Config {
            heartbeat_interval,
            ..usual.clone()
        });
        let cookie = script.cookie(&init(&parameters));
        script.send(&[Chunk::CookieEcho(&cookie)]);
        // Each new address is tested first (RFC 9260 §5.4).
        answer_without_room(&mut script, Duration::from_secs(1), 0);
        let last = send_to_peer(&mut script, 60).wrapping_sub(1);
        // It has a little room, but not enough for a message.
        for window in [0, 50] {
            script.send(&[sack(last, window, &[])]);
            answer_without_room(&mut script, Duration::from_hours(2), window);
        }
        assert_eq!(script.amf.closed(), None, "{count} addresses");
        assert_eq!(script.amf.path_changes(), [], "{count} addresses");
    }
}

/// Lets time pass, in which the peer answers everything at once, but takes no data.
fn answer_without_room(script: &mut Script, duration: Duration, window: u32) {
    let end = script.now.after(duration);
    let last = script.amf_first.wrapping_sub(1);
    let mut sent = Vec::<Datagram>::new();
    loop {
        for datagram in core::mem::take(&mut sent) {
            script.from = datagram.destination;
            for chunk in chunks(&[datagram]) {
                sent.extend(match chunk {
                    Chunk::Heartbeat(info) => script.send(&[Chunk::HeartbeatAck(info)]),
                    Chunk::Data(_) => script.send(&[sack(last, window, &[])]),
                    _ => Vec::new(),
                });
            }
        }
        if sent.is_empty() {
            let next = script.amf.endpoint.next_timeout();
            let Some(next) = next.filter(|next| *next <= end) else {
                break;
            };
            sent = script.wait(next.since(script.now));
        }
    }
    script.now = end;
}

/// It says that it has no room, and then nothing.
#[test]
fn a_peer_without_room_that_falls_silent_is_given_up() {
    let mut script = Script::open(Config::default());
    let first = send_to_peer(&mut script, 2);
    script.send(&[sack(first, 0, &[])]);
    script.wait(Duration::from_mins(20));
    assert_eq!(script.amf.closed(), Some(CloseReason::Unreachable));
}

/// Once the peer has room again, what it does not acknowledge got lost.
#[test]
fn a_peer_with_room_again_has_to_take_what_we_send() {
    let mut script = Script::open(Config {
        heartbeat_interval: Duration::from_hours(3),
        ..Config::default()
    });
    let first = send_to_peer(&mut script, 2);
    script.send(&[sack(first, 0, &[])]);
    for _ in 0..200 {
        script.send(&[sack(first, 1000, &[])]); // Just enough.
        script.wait(Duration::from_mins(1));
    }
    assert_eq!(script.amf.closed(), Some(CloseReason::Unreachable));
}

#[test]
fn a_window_smaller_than_a_packet_still_has_room() {
    let mut script = Script::open(Config {
        max_packet: 9000,
        max_message: 1000,
        receive_window: 4000,
        ..Config::default()
    });
    let window = |answer: &[Datagram]| match chunks(answer).next() {
        Some(Chunk::Sack(sack)) => sack.window,
        other => panic!("{other:?}"),
    };
    let answer = script.send(&[Chunk::Data(data(FIRST, 0, &[1; 1000]))]);
    assert_eq!(window(&answer), 4000);
    // The next one never comes, so these wait. Each takes 1,064 octets, with overhead.
    let answer = script.send(&[Chunk::Data(data(FIRST + 2, 2, &[1; 1000]))]);
    assert_eq!(window(&answer), 2936);
    let answer = script.send(&[Chunk::Data(data(FIRST + 3, 3, &[1; 1000]))]);
    assert_eq!(window(&answer), 0, "less than half");
}

#[test]
fn a_peer_can_throw_away_what_it_had() {
    let mut script = Script::open(Config::default());
    let id = script.amf.opened().unwrap();
    for i in 0..3 {
        let next = message(0, &[i; 100]);
        script
            .amf
            .call(script.now, |amf, ctx| amf.send(id, next, ctx))
            .0
            .unwrap();
    }
    let before = script.amf_first.wrapping_sub(1);
    script.send(&[sack(before, 50_000, &[(2, 3)])]);
    script.send(&[sack(before, 50_000, &[])]);
    let repeated = script.wait(Duration::from_secs(1));
    let numbers: Vec<_> = chunks(&repeated)
        .filter_map(|chunk| match chunk {
            Chunk::Data(it) => Some(it.number.wrapping_sub(before)),
            _ => None,
        })
        .collect();
    assert_eq!(numbers, [1, 2, 3]);
}

#[test]
fn no_more_goes_out_at_once_than_the_window_allows() {
    let mut script = Script::open(Config::default());
    let id = script.amf.opened().unwrap();
    let next = message(0, &vec![0; 100_000]);
    let send = |amf: &mut rusty_core_sctp::Endpoint, ctx: &mut rusty_core_sctp::Ctx<'_>| {
        amf.send(id, next, ctx)
    };
    let (sending, burst) = script.amf.call(script.now, send);
    sending.unwrap();
    // The window of 4,404 octets and up to one packet more, RFC 9260 §7.2.1 and §6.1.
    assert_eq!(burst.len(), 4);
    assert!(burst.iter().all(|datagram| datagram.octets.len() <= 1240));
    // An acknowledgement lets the same amount out, and one more while the window grows.
    let answer = script.send(&[sack(script.amf_first.wrapping_add(3), 100_000, &[])]);
    assert_eq!(answer.len(), 4);
}

#[test]
fn addresses_that_a_peer_lists_get_nothing_but_heartbeats() {
    let mut script = Script::new(Config::default());
    let list = addresses(&[
        "192.0.2.1",
        "198.51.100.7",
        "198.51.100.7",
        "192.0.2.2", // Ours.
        "127.0.0.1",
        "224.0.0.1",
        "2001:db8::1", // We have no address of this family.
    ]);
    let cookie = script.cookie(&init(&list));
    let mut sent = script.send(&[Chunk::CookieEcho(&cookie)]);
    script.send(&[Chunk::Data(data(FIRST, 0, b"x"))]);
    let id = script.amf.opened().unwrap();
    let (sending, more) = script
        .amf
        .call(script.now, |amf, ctx| amf.send(id, message(0, b"x"), ctx));
    sending.unwrap();
    sent.extend(more);
    sent.extend(script.wait(Duration::from_mins(3)));
    let mut other = Vec::new();
    for datagram in &sent {
        if datagram.destination != script.from {
            assert_eq!(datagram.destination, ip("198.51.100.7"));
            other.extend(names(std::slice::from_ref(datagram)));
        }
    }
    assert!(other.len() > 3);
    assert!(other.iter().all(|name| *name == "HEARTBEAT"));
}

#[test]
fn nobody_can_block_a_peer_by_claiming_its_address() {
    let mut script = Script::new(Config::default());
    let list = addresses(&["203.0.113.66", "192.0.2.1"]);
    script.from = ip("203.0.113.66");
    let cookie = script.cookie(&init(&list));
    script.send(&[Chunk::CookieEcho(&cookie)]);
    assert_eq!(script.amf.events.len(), 1);

    // The true owner of the address.
    script.from = ip("192.0.2.1");
    let cookie = script.cookie(&init(&[]));
    script.send(&[Chunk::CookieEcho(&cookie)]);
    assert_eq!(script.amf.events.len(), 2);
    script.send(&[Chunk::Data(data(FIRST, 0, b"mine"))]);
    let Some(Event::Received { association, .. }) = script.amf.events.last() else {
        panic!()
    };
    let Event::Opened {
        association: new, ..
    } = &script.amf.events[1]
    else {
        panic!()
    };
    assert_eq!(association, new);
}

/// Two addresses of a peer, and a stranger that listed the second one before.
#[test]
fn a_claimed_address_still_works_for_its_owner() {
    let mut script = Script::new(Config::default());
    script.from = ip("203.0.113.66");
    let cookie = script.cookie(&init(&addresses(&["198.51.100.1"])));
    script.send(&[Chunk::CookieEcho(&cookie)]);

    script.from = ip("192.0.2.1");
    let cookie = script.cookie(&init(&addresses(&["198.51.100.1"])));
    script.send(&[Chunk::CookieEcho(&cookie)]);
    script.amf.events.clear();
    script.from = ip("198.51.100.1");
    script.send(&[Chunk::Data(data(FIRST, 0, b"mine"))]);
    assert_eq!(script.amf.messages(), [message(0, b"mine")]);

    // The claim does not keep us from calling the owner either.
    let peer = [ip("203.0.113.66"), ip("198.51.100.1")];
    let mut connect = |peer| {
        script
            .amf
            .call(script.now, |amf, ctx| amf.connect(&[peer], GNB_PORT, ctx))
            .0
    };
    assert_eq!(connect(peer[0]), Err(ConnectError::Exists));
    assert!(connect(peer[1]).is_ok());
}

#[test]
fn nobody_can_answer_in_place_of_the_peer_that_we_call() {
    let mut script = Script::new(Config::default());
    let peer = script.from;
    let (call, _) = script
        .amf
        .call(script.now, |amf, ctx| amf.connect(&[peer], GNB_PORT, ctx));
    call.unwrap();
    script.from = ip("203.0.113.66");
    let list = addresses(&["192.0.2.1"]);
    let answer = script.send(&[Chunk::Init(init(&list))]);
    assert_eq!(names(&answer), [""; 0]);
    // The peer itself can call at the same time (RFC 9260 §5.2.1).
    script.from = peer;
    assert_eq!(names(&script.send(&[Chunk::Init(init(&[]))])), ["INIT ACK"]);
}

#[test]
fn an_unproved_address_gets_no_answers_but_heartbeats() {
    let mut script = Script::new(Config::default());
    let first = script.from;
    let cookie = script.cookie(&init(&addresses(&["198.51.100.1"])));
    script.send(&[Chunk::CookieEcho(&cookie)]);
    script.from = ip("198.51.100.1");
    let wrong = Data {
        stream: 99,
        ..data(FIRST, 0, b"x")
    };
    let whole = &[0xFE, 0, 0, 4];
    let mut answers = script.send(&[Chunk::Data(wrong), Chunk::Unknown { kind: 0xFE, whole }]);
    let cumulative = script.amf_first.wrapping_sub(1);
    answers.extend(script.send(&[Chunk::Shutdown { cumulative }]));
    assert_eq!(names(&answers), ["ERROR", "ERROR", "SACK", "SHUTDOWN ACK"]);
    assert!(answers.iter().all(|answer| answer.destination == first));
}

#[test]
fn shutting_down_ends_even_if_the_peer_never_stops_sending() {
    let mut script = Script::open(Config::default());
    let id = script.amf.opened().unwrap();
    let ((), sent) = script
        .amf
        .call(script.now, |amf, ctx| amf.shut_down(id, ctx));
    assert_eq!(names(&sent), ["SHUTDOWN"]);
    for i in 0..400_u16 {
        script.wait(Duration::from_secs(1));
        if script.amf.closed().is_some() {
            break;
        }
        let next = data(FIRST + u32::from(i), i, b"x");
        assert_eq!(names(&script.send(&[Chunk::Data(next)])), ["SHUTDOWN"]);
    }
    assert_eq!(script.amf.closed(), Some(CloseReason::ShutdownTimeout));
}

#[test]
fn a_peer_that_returns_while_we_close_has_to_wait() {
    let mut script = Script::open(Config::default());
    let answer = script.send(&[Chunk::Shutdown {
        cumulative: script.amf_first.wrapping_sub(1),
    }]);
    assert_eq!(names(&answer), ["SHUTDOWN ACK"]);
    // RFC 9260 §9.2.
    let answer = script.send_with_tag(0, &[Chunk::Init(init(&[]))]);
    assert_eq!(names(&answer), ["SHUTDOWN ACK"]);
    script.send(&[Chunk::ShutdownComplete { reflected: false }]);
    assert_eq!(script.amf.closed(), Some(CloseReason::Finished));
}

#[test]
fn the_cookie_holds_no_key_and_nothing_secret_is_printed() {
    let mut script = Script::new(Config::default());
    let saved = script.amf.saved();
    let key = saved.split("\"current\":\"").nth(1).unwrap();
    let key = &key[..64];
    let cookie = script.cookie(&init(&[]));
    let cookie: Vec<_> = cookie.iter().map(|octet| format!("{octet:02x}")).collect();
    assert!(!cookie.concat().contains(key));
    assert!(!format!("{:?}", script.amf.endpoint).contains(key));
}

#[test]
fn what_ends_a_packet_too_early_ends_it_there() {
    let mut script = Script::open(Config::default());
    // A HEARTBEAT, and a chunk that says that it is longer than the packet.
    let mut packet = Builder::new(GNB_PORT, AMF_PORT, script.amf_tag)
        .with(&Chunk::Heartbeat(&[0, 1, 0, 4]))
        .with(&Chunk::Data(data(FIRST, 0, b"cut off")))
        .finish();
    packet.truncate(packet.len() - 4);
    let packet = with_checksum(&packet);
    assert_eq!(names(&script.send_octets(&packet)), ["HEARTBEAT ACK"]);
    assert_eq!(script.amf.messages(), []);
}

/// Writes the right checksum for the chunks of a packet.
fn with_checksum(packet: &[u8]) -> Vec<u8> {
    let crc = packet.iter().enumerate().fold(u32::MAX, |crc, (i, octet)| {
        let octet = if (8..12).contains(&i) { 0 } else { *octet };
        (0..8).fold(crc ^ u32::from(octet), |crc, _| {
            (crc >> 1) ^ (0x82F6_3B78 * (crc & 1))
        })
    });
    let mut packet = packet.to_vec();
    packet[8..12].copy_from_slice(&(!crc).to_le_bytes());
    packet
}

#[test]
fn a_parameter_that_is_known_is_read_as_what_it_is() {
    let list = addresses(&["192.0.2.1", "2001:db8::1"]);
    let kinds: Vec<_> = Parameter::list(&list)
        .map(|parameter| parameter.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            ParameterKind::Address(ip("192.0.2.1")),
            ParameterKind::Address(ip("2001:db8::1")),
        ]
    );
}

#[test]
fn numbers_can_pass_their_end() {
    let mut script = Script::new(Config::default());
    let cookie = script.cookie(&Init {
        first_number: u32::MAX - 1,
        ..init(&[])
    });
    script.send(&[Chunk::CookieEcho(&cookie)]);
    // The number of a message has 16 bits, that of a chunk 32.
    for i in 0..=u32::from(u16::MAX) + 2 {
        let sequence = u16::try_from(i % 0x1_0000).unwrap();
        let number = (u32::MAX - 1).wrapping_add(i);
        script.send(&[Chunk::Data(data(number, sequence, b"x"))]);
        assert_eq!(script.amf.events.len(), 2, "{i}");
        script.amf.events.truncate(1);
    }
}

#[test]
fn our_own_numbers_can_pass_their_end() {
    let mut script = Script::open(Config::default());
    let id = script.amf.opened().unwrap();
    // A saved endpoint is a way to begin with other numbers. It has them with a higher half.
    let saved = |number: u32| (1_u64 << 32 | u64::from(number)).to_string();
    let first = script.amf_first;
    let changed = script.amf.saved();
    let changed = changed.replace(&saved(first), &saved(u32::MAX - 5));
    let changed = changed.replace(&saved(first - 1), &saved(u32::MAX - 6));
    script.amf.endpoint = serde_json::from_str(&changed).unwrap();
    for i in 0..70_000_u32 {
        let number = (u32::MAX - 5).wrapping_add(i);
        let (sending, sent) = script
            .amf
            .call(script.now, |amf, ctx| amf.send(id, message(0, b"x"), ctx));
        sending.unwrap();
        let Some(Chunk::Data(next)) = chunks(&sent).next() else {
            panic!("{i}")
        };
        let sequence = u16::try_from(i % 0x1_0000).unwrap();
        assert_eq!((next.number, next.sequence), (number, sequence));
        script.send(&[sack(number, 100_000, &[])]);
    }
}

#[test]
fn an_address_that_is_there_twice_is_refused() {
    let mut rng = ChaCha8Rng::seed_from_u64(1);
    let own = ip("192.0.2.2");
    let endpoint = Endpoint::new(vec![own, own], AMF_PORT, Config::default(), &mut rng);
    assert_eq!(endpoint.err(), Some(InvalidConfig::Address));
}

#[test]
fn a_config_that_cannot_work_is_refused() {
    let check = |change: fn(&mut Config)| {
        let mut config = Config::default();
        change(&mut config);
        let mut rng = ChaCha8Rng::seed_from_u64(1);
        Endpoint::new(vec![ip("192.0.2.2")], AMF_PORT, config, &mut rng).err()
    };
    assert_eq!(check(|_| {}), None);
    let long = |config: &mut Config| config.max_message = 200_000;
    assert_eq!(check(long), Some(InvalidConfig::ReceiveWindow));
    let small = |config: &mut Config| config.send_buffer = 128 * 1024;
    assert_eq!(check(small), Some(InvalidConfig::SendBuffer));
    let slow = |config: &mut Config| config.acknowledgement_delay = millis(501);
    assert_eq!(check(slow), Some(InvalidConfig::AcknowledgementDelay));
    let backwards = |config: &mut Config| config.min_timeout = Duration::from_secs(2);
    assert_eq!(check(backwards), Some(InvalidConfig::Timeout));
}

const OURS: [&str; 2] = ["192.0.2.2", "198.51.100.2"];

/// An association to an AMF with two addresses, which uses the first one.
fn open_to_two(config: &Config) -> Script {
    let mut script = Script::new(config.clone());
    script.amf = Host::new(&OURS, AMF_PORT, config.clone(), 1);
    let cookie = script.cookie(&init(&[]));
    script.send(&[Chunk::CookieEcho(&cookie)]);
    script
}

/// Where the DATA came from.
fn data_sources(sent: &[Datagram]) -> Vec<Option<IpAddr>> {
    let with_data = sent
        .iter()
        .filter(|datagram| names(core::slice::from_ref(*datagram)).contains(&"DATA"));
    with_data.map(|datagram| datagram.source).collect()
}

/// The first message still went out from the address that is gone, and the second one from the
/// other. When the first one gets no answer, there is no reason to change back.
#[test]
fn a_late_timeout_does_not_blame_the_address_of_a_later_message() {
    let mut script = open_to_two(&Config::default());
    let mut heartbeat = Vec::new();
    while !names(&heartbeat).contains(&"HEARTBEAT") {
        heartbeat = script.wait(Duration::from_millis(1));
    }
    script.wait(Duration::from_millis(300));
    send_to_peer(&mut script, 1);
    // The heartbeat fails first.
    let sent = script.wait(Duration::from_millis(800));
    assert_eq!(data_sources(&sent), []);
    let id = script.amf.opened().unwrap();
    let call = |amf: &mut Endpoint, ctx: &mut Ctx<'_>| amf.send(id, message(0, b"second"), ctx);
    let (_, second) = script.amf.call(script.now, call);
    assert_eq!(data_sources(&second), [Some(ip(OURS[1]))]);
    let repeated = script.wait(Duration::from_millis(300));
    assert_eq!(data_sources(&repeated), [Some(ip(OURS[1]))]);
}

/// The peer answered each time that it had no room, so our address works.
#[test]
fn we_stay_at_an_address_when_the_peer_has_room_again() {
    let mut script = open_to_two(&Config::default());
    let first = send_to_peer(&mut script, 1);
    for window in [0, 100_000] {
        script.send(&[sack(first.wrapping_sub(1), window, &[])]);
    }
    let repeated = script.wait(Duration::from_millis(1100));
    assert_eq!(data_sources(&repeated), [Some(ip(OURS[0]))]);
}
