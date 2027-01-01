//! Decoding takes memory in proportion to the octets that arrived.
//!
//! The only test in this file, because it measures the whole process.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{octets, samples};
use peak_alloc::PeakAlloc;
use rusty_core_codec::{
    MAX_MESSAGE_LEN,
    nas::{self, sm},
    ngap, xnap,
};

#[global_allocator]
static MEMORY: PeakAlloc = PeakAlloc;

/// Most memory that decoding took at any time, in octets.
#[expect(
    clippy::let_underscore_must_use,
    reason = "only the memory counts, not the result"
)]
fn peak(octets: &[u8]) -> usize {
    MEMORY.reset_peak_usage();
    let before = MEMORY.current_usage();
    let _ = ngap::Message::decode(octets);
    let _ = xnap::Message::decode(octets);
    let _ = nas::Message::decode(octets);
    let _ = sm::Message::decode(octets);
    let _ = ngap::SetupRequestTransfer::decode(octets);
    let _ = ngap::SetupResponseTransfer::decode(octets);
    let _ = ngap::SetupFailureTransfer::decode(octets);
    let _ = ngap::ModifyRequestTransfer::decode(octets);
    let _ = ngap::ModifyResponseTransfer::decode(octets);
    let _ = ngap::NotifyTransfer::decode(octets);
    let _ = ngap::HandoverAcceptedTransfer::decode(octets);
    let _ = ngap::HandoverCommandTransfer::decode(octets);
    let _ = ngap::SourceContainer::decode(octets);
    MEMORY.peak_usage() - before
}

/// The length of what follows, as NGAP writes it for up to 16,383 octets.
fn with_length(content: &[u8]) -> Vec<u8> {
    let length = u16::try_from(content.len()).unwrap();
    assert!(length < 1 << 14);
    let mut octets = (length | 1 << 15).to_be_bytes().to_vec();
    octets.extend(content);
    octets
}

#[test]
fn memory_is_bounded() {
    // Messages that claim more than they have: 65,535 elements, 1024 slices in a
    // network, 256 tracking areas, NAS elements of 65,535 octets, 256 sessions, a rule
    // of 65,535 octets with 15 filters, 64 flows, 65,536 connections to reset. Between
    // gNBs: 256 tracking areas, 256 sessions.
    let claims = [
        "0015000400FFFF",
        "00150010000001 0066 00 09 00 000001 00 99F907 FFC0",
        "0015000B000001 0066 00 04 FF 000001",
        "7E004100 7E FFFF 01",
        "7E004179 FFFF 01",
        "7E006701 FFFF 2E",
        "001D000A000001 004A 00 03 FF 0005",
        "2E0501C2 11 0004 01 FFFF 3F 06 060001 060001",
        "000001 0088 00 02 FC00",
        "00110009000001 004B 00 02 FFFF",
        "2000000B000001 002A 40 04 FF 000A 80",
        "00140009000001 0058 00 02 40 C4",
    ];
    for claim in claims {
        let octets = octets(claim);
        assert!(peak(&octets) < 1024, "{claim}: {}", peak(&octets));
    }

    // The exception: 255 applications in an operator-defined access category (TS
    // 24.501 §9.11.3.38). `oxirush-nas` makes room for them before it reads them.
    let list = octets("7E00420101 76 0006 05 00 00 02 01 FF");
    assert!(peak(&list) < 16 * 1024, "{}", peak(&list));
    // It does the same for the parameters of a flow, of which there can be 63.
    let accept = octets("2E0501C2 11 0009 01 0006 31 31 01 01 FF 09 06 060001 060001");
    let flow = [&accept[..], &[0x79, 0, 3, 1, 0x20, 0x7F]].concat();
    assert!(peak(&flow) < 4 * 1024, "{}", peak(&flow));

    // Messages full of the smallest things that take the most memory.
    let elements = {
        let mut body = vec![0, 0x0F, 0xFF];
        body.extend([0x03, 0xE7, 0x00, 0x00].repeat(0x0FFF)[..].iter());
        body.truncate(16_383);
        [vec![0, 21, 0], with_length(&body)].concat()
    };
    let slices = [
        vec![0x7E, 0, 0x42, 1, 1, 0x15, 255],
        [1, 1].repeat(127),
        vec![1],
    ]
    .concat();
    let flows = {
        let flows = [1, 0x20, 0x41, 1, 1, 9].repeat(10_900);
        let length = u16::try_from(flows.len()).unwrap().to_be_bytes();
        [&accept[..], &[0x79], &length, &flows].concat()
    };
    assert!(sm::Message::decode(&flows).is_ok());
    // Rules with one filter, and rules with 15 filters.
    let with_rules = |rule: &[u8]| {
        let rules = rule.repeat(65_000 / rule.len());
        let length = u16::try_from(rules.len()).unwrap().to_be_bytes();
        let start = [0x2E, 5, 1, 0xC2, 0x11];
        [&start[..], &length, &rules, &[6, 6, 0, 1, 6, 0, 1]].concat()
    };
    let rules = with_rules(&[1, 0, 6, 0x21, 0x31, 1, 1, 0, 9]);
    let filters: Vec<_> = (0..15).flat_map(|id| [0x30 | id, 1, 1]).collect();
    let filters = with_rules(&[&[1, 0, 48, 0x2F][..], &filters, &[0, 9]].concat());
    // Their numbers repeat, which is only seen once all of them are read.
    for message in [&rules, &filters] {
        let error = sm::Message::decode(message).unwrap_err();
        assert_eq!(error.fault(), sm::Fault::QosSemantics);
    }
    // A filter of 3 octets has an entry in the list of its rule, and `oxirush-nas` makes
    // one for its component too. That is the most that any message takes.
    let most = peak(&filters);
    assert!(most < 64 * filters.len(), "{most}");
    // The shortest connections to reset have the number 0 of the gNB.
    let reset = ngap::Message::from(ngap::NgReset {
        cause: Some(ngap::Cause::Misc(ngap::CauseMisc::Unspecified)),
        reset: ngap::ResetType::Connections(vec![ngap::ConnectionIds::Ran(0.into()); 40_000]),
    });
    let mut messages = vec![elements, slices, vec![0x7E; MAX_MESSAGE_LEN], flows, rules];
    messages.push(reset.encode().unwrap());
    // The most radio bearers, each with one flow.
    let mut container = samples::source_container();
    container.sessions = vec![
        ngap::SessionToMove {
            session: container.sessions[0].session,
            flows: container.sessions[1].flows.clone(),
            bearers: vec![container.sessions[0].bearers[1].clone(); 32],
        };
        256
    ];
    messages.push(container.encode().unwrap().0);
    messages.extend(samples::ngap().iter().map(|m| m.encode().unwrap()));
    messages.extend(samples::xnap().iter().map(|m| m.encode().unwrap()));
    messages.extend(samples::nas().iter().map(|m| m.encode().unwrap()));
    messages.extend(samples::sm().iter().map(|m| m.encode().unwrap()));
    for message in messages {
        let peak = peak(&message);
        let limit = 1024 + 40 * message.len();
        assert!(
            peak < limit,
            "{peak} for {} octets: {:02x?}",
            message.len(),
            &message[..20.min(message.len())]
        );
    }
}
