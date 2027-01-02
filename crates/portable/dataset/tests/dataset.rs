//! Records whole runs and reads the files back.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::cell::RefCell;
use std::io::{self, Write};
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use parquet::{
    file::reader::{FileReader, SerializedFileReader},
    record::Field,
};
use rusty_core_codec::{eap, nas, ngap};
use rusty_core_crypto::{
    Direction, NasCount,
    key::{KAmf, KGnb, KNasEnc, KNasInt},
};
use rusty_core_dataset::{Dataset, Missing, Needed, Recorder, VERSION};
use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_node::{EventId, EventKind, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::{OpenScenario, Scenario};
use rusty_core_setup::{AnyNode, Event, Message, SimKeys, Simulation, Timer};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const REGISTRATION: &str = include_str!("../../../../scenarios/one-registration.yaml");
const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const TWO_GROUPS: &str = include_str!("../../../../scenarios/two-groups.yaml");
const FAULTS: &str = include_str!("../../../../scenarios/faults.yaml");
const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
const MISBEHAVIOR: &str = include_str!("../../../../scenarios/misbehaving-phones.yaml");

fn without_export() -> String {
    let changed = REGISTRATION.replace("export_keys: true", "export_keys: false");
    assert_ne!(changed, REGISTRATION);
    changed
}

/// Runs a scenario. `watch` sees it too.
fn record(yaml: &str, watch: impl Observer<AnyNode>) -> Dataset<Vec<u8>> {
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let recorder = Recorder::new(
        &scenario,
        yaml,
        simulation.names.clone(),
        simulation.addresses.clone(),
        |_| Ok(Vec::new()),
    );
    let mut observers = (recorder.expect("memory can be written"), watch);
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut observers);
    observers
        .0
        .finish(Some(&simulation))
        .expect("memory can be written")
}

fn json(dataset: &Dataset<Vec<u8>>, name: &str) -> Value {
    serde_json::from_slice(&dataset.files[name]).expect("valid JSON")
}

fn hexadecimal(octets: &[u8]) -> String {
    let digits: Vec<_> = octets.iter().map(|octet| format!("{octet:02x}")).collect();
    digits.concat()
}

/// A key from `keys.json`.
fn octets<const N: usize>(value: &Value) -> [u8; N] {
    let text = value.as_str().expect("a key is text");
    assert_eq!(text.len(), 2 * N);
    std::array::from_fn(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap())
}

/// A captured packet: its time, its identifier, its SCTP stream and the message in it.
struct Packet {
    nanoseconds: u64,
    event: u64,
    stream: u16,
    message: Vec<u8>,
}

/// Reads a capture of N2 that has only short messages.
fn packets(file: &[u8]) -> Vec<Packet> {
    let packets = captured(file).into_iter();
    let packets = packets.map(|(nanoseconds, event, packet)| {
        // The headers of IPv6, SCTP and the chunk, whose length counts its own.
        let length = usize::from(u16::from_be_bytes([packet[54], packet[55]]));
        Packet {
            nanoseconds,
            event,
            stream: u16::from_be_bytes([packet[60], packet[61]]),
            message: packet[68..52 + length].to_vec(),
        }
    });
    packets.collect()
}

/// The time, the identifier and the octets of a packet in a capture.
type Captured = (u64, u64, Vec<u8>);

/// Every packet in a capture.
fn captured(file: &[u8]) -> Vec<Captured> {
    let packets = captured_with_comments(file).into_iter();
    packets.map(|(packet, _)| packet).collect()
}

/// Like [`captured`], with the comment of each packet. It is empty if there is none.
fn captured_with_comments(mut file: &[u8]) -> Vec<(Captured, String)> {
    fn four(from: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(from[at..at + 4].try_into().unwrap())
    }
    let mut packets = Vec::new();
    while !file.is_empty() {
        let (block, rest) = file.split_at(four(file, 4) as usize);
        file = rest;
        if four(block, 0) != 6 {
            continue;
        }
        let packet = &block[28..28 + four(block, 20) as usize];
        let mut options = &block[28 + packet.len().next_multiple_of(4)..];
        let mut comment = String::new();
        if options[..2] == [1, 0] {
            let length = usize::from(u16::from_le_bytes([options[2], options[3]]));
            comment = String::from_utf8(options[4..4 + length].to_vec()).unwrap();
            options = &options[4 + length.next_multiple_of(4)..];
        }
        assert_eq!(options[..4], [5, 0, 8, 0]);
        let packet = (
            u64::from(four(block, 12)) << 32 | u64::from(four(block, 16)),
            u64::from_le_bytes(options[4..12].try_into().unwrap()),
            packet.to_vec(),
        );
        packets.push((packet, comment));
    }
    packets
}

fn decode(octets: &[u8]) -> ngap::Message {
    let received = ngap::Message::decode(octets).expect("a valid NGAP message");
    received.message
}

/// Keeps every NGAP message as it was sent, and when.
#[derive(Default)]
struct Sent(Vec<(u64, u64, ngap::Message)>);

impl Observer<AnyNode> for Sent {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Sent { message, .. } = event.kind
            && let Message::N2(octets) = message.with_keys()
        {
            let (time, id) = (event.time.as_nanos(), event.id.as_u64());
            self.0.push((time, id, decode(octets)));
        }
    }
}

#[test]
fn a_capture_has_every_message_without_the_key() {
    let mut sent = Sent::default();
    let dataset = record(REGISTRATION, &mut sent);

    let captured: Vec<_> = packets(&dataset.files["n2.pcapng"])
        .iter()
        .map(|packet| (packet.nanoseconds, packet.event, decode(&packet.message)))
        .collect();

    let mut keys = 0;
    for (_, _, message) in &mut sent.0 {
        if let ngap::Message::InitialContextSetupRequest(request) = message {
            request.key = ngap::KGnb::from_bytes([0; 32]);
            keys += 1;
        }
    }
    assert_eq!(keys, 1);
    assert_eq!(captured, sent.0);
}

/// The NAS messages on the radio, with their time, their event and the nodes.
#[derive(Default)]
struct Radio(Vec<(u64, u64, [NodeId; 2], Vec<u8>)>);

impl Observer<AnyNode> for Radio {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let EventKind::Sent { to, message } = event.kind else {
            return;
        };
        let (Message::Uplink(Uplink::Connect { nas, .. } | Uplink::Nas(nas))
        | Message::Downlink(Downlink::Nas(nas))) = message.without_keys()
        else {
            return;
        };
        let when = (event.time.as_nanos(), event.id.as_u64());
        self.0.push((when.0, when.1, [event.node, to], nas.0));
    }
}

/// `scripts/check-capture.sh` has Wireshark read them.
#[test]
fn a_capture_of_the_radio_has_every_message_of_a_phone() {
    let yaml = PING.replace("[n1, n2, n3, n4]", "[n1]");
    let mut sent = Radio::default();
    let dataset = record(&yaml, &mut sent);

    let expected = sent.0.into_iter().map(|(time, event, [from, to], nas)| {
        let address = |node: NodeId| (0x2001_0db8 << 96 | u128::from(node.as_u64())).to_be_bytes();
        // The name of the dissector, both addresses and the end of the header.
        let header = [
            &[0, 12, 0, 8][..],
            b"nas-5gs\0",
            &[0, 22, 0, 16],
            &address(from),
            &[0, 23, 0, 16],
            &address(to),
            &[0; 4],
        ];
        (time, event, [&header.concat(), &nas[..]].concat())
    });
    let captured = captured(&dataset.files["n1.pcapng"]);
    assert_eq!(captured, expected.collect::<Vec<_>>());
    assert!(captured.len() > 8, "{}", captured.len());
}

/// Whether the message in a packet of N1 has a header that says it is encrypted.
fn is_ciphered(packet: &[u8]) -> bool {
    matches!(nas::Pdu::decode(&packet[56..]), Ok(nas::Pdu::Protected(message))
        if message.header().is_ciphered())
}

/// `scripts/check-capture.sh` has Wireshark read the copy.
#[test]
fn the_decrypted_copy_reads_like_a_run_without_encryption() {
    let edited = |from: &str, to: &str| {
        let yaml = PING.replace(from, to);
        assert_ne!(yaml, PING);
        record(&yaml, ()).files
    };
    let files = record(PING, ()).files;
    let sent = captured(&files["n1.pcapng"]);
    let copy = captured(&files["n1-decrypted.pcapng"]);
    let encrypted = sent.iter().filter(|(_, _, packet)| is_ciphered(packet));
    let encrypted = encrypted.count();
    assert!(encrypted >= 5, "{encrypted}");
    assert!(!copy.iter().any(|(_, _, packet)| is_ciphered(packet)));

    // Each message has the same time, event and nodes, and only the encrypted ones differ. They
    // say so.
    assert_eq!(sent.len(), copy.len());
    for (sent, copy) in sent.iter().zip(&copy) {
        assert_eq!(
            (sent.0, sent.1, &sent.2[..56]),
            (copy.0, copy.1, &copy.2[..56])
        );
        assert_eq!(sent.2 != copy.2, is_ciphered(&sent.2));
    }
    let comments = |file: &[u8]| {
        let text = b"decrypted, without its security header";
        file.windows(text.len()).filter(|part| part == text).count()
    };
    assert_eq!(comments(&files["n1-decrypted.pcapng"]), encrypted);
    assert_eq!(comments(&files["n1.pcapng"]), 0);

    // Without encryption, the phone and the core say the same, except that the Security Mode
    // Command chooses it, which is not encrypted.
    let open = edited("  security:", "  security:\n    ciphering: nea0");
    let open = captured(&open["n1-decrypted.pcapng"]);
    assert_eq!(open.len(), copy.len());
    let differ = open.iter().zip(&copy).filter(|(open, copy)| open != copy);
    assert_eq!(differ.count(), 1);

    // The copy changes nothing else, and does not need the export of keys.
    let without = edited("  decrypted_n1: true\n", "");
    assert!(!without.contains_key("n1-decrypted.pcapng"));
    for name in ["events.parquet", "keys.json", "n1.pcapng", "n2.pcapng"] {
        assert_eq!(without[name], files[name], "{name}");
    }
    let without = edited("export_keys: true", "export_keys: false");
    assert!(!without.contains_key("keys.json"));
    assert_eq!(without["n1-decrypted.pcapng"], files["n1-decrypted.pcapng"]);
}

/// Everything that can happen to the keys of a phone: it loses them, it comes back with them, it
/// gets new ones, and the AMF restarts.
#[test]
fn only_what_was_broken_on_purpose_cannot_be_decrypted() {
    let (start, end) = FAULTS.split_once("  lost-setup:").unwrap();
    let (_, end) = end.split_once("\ncapture:").unwrap();
    let fault = "{at: 0s, do: change, who: {interface: n2, from: amf}, chance: \"60%\"}";
    let changes = format!("{start}  broken-n2: {fault}\ncapture:{end}");

    for yaml in [FAULTS, MISBEHAVIOR, &changes] {
        let yaml = yaml.replace("\ncapture:", "\ncapture:\n  decrypted_n1: true");
        let dataset = record(&yaml, ());
        let rows = rows(&dataset).into_iter();
        let rows: BTreeMap<_, _> = rows.map(|row| (row["id"].as_u64().unwrap(), row)).collect();
        let copy = &dataset.files["n1-decrypted.pcapng"];
        for ((_, id, packet), comment) in captured_with_comments(copy) {
            if !is_ciphered(&packet) {
                continue;
            }
            assert!(
                comment.starts_with("as it was sent, because"),
                "{id}: {comment}"
            );
            let source = &rows[&rows[&id]["label"].as_u64().expect("a label")];
            if source["name"] == "Misbehaves" {
                assert_eq!(source["node"], rows[&id]["node"]);
            } else {
                assert_eq!(source["name"], "Changed");
            }
        }
    }
}

/// Something that was sent over UDP.
struct Datagram {
    nanoseconds: u64,
    event: u64,
    nodes: [NodeId; 2],
    port: u16,
    octets: Vec<u8>,
}

#[derive(Default)]
struct Datagrams(Vec<Datagram>);

impl Observer<AnyNode> for Datagrams {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let EventKind::Sent { to, message } = event.kind else {
            return;
        };
        let (port, octets) = match message.without_keys() {
            Message::N3(datagram) => (2152, datagram.octets),
            Message::N4(datagram) => (8805, datagram.0),
            _ => return,
        };
        self.0.push(Datagram {
            nanoseconds: event.time.as_nanos(),
            event: event.id.as_u64(),
            nodes: [event.node, to],
            port,
            octets,
        });
    }
}

/// `scripts/check-capture.sh` checks the headers.
#[test]
fn captures_have_everything_between_gnb_upf_and_smf() {
    let mut sent = Datagrams::default();
    let dataset = record(PING, &mut sent);
    let addresses = Simulation::new(&Scenario::parse(PING).unwrap()).unwrap();
    let addresses = addresses.addresses;

    for (name, port) in [("n3.pcapng", 2152), ("n4.pcapng", 8805)] {
        let of_port = sent.0.iter().filter(|sent| sent.port == port);
        let expected = of_port.map(|sent| {
            let ends = sent.nodes.map(|node| addresses[&node].octets()).concat();
            let octets = sent.octets.clone();
            (sent.nanoseconds, sent.event, ends, port, octets)
        });
        let captured = captured(&dataset.files[name]).into_iter();
        let captured = captured.map(|(time, id, packet)| {
            let port = u16::from_be_bytes([packet[22], packet[23]]);
            (
                time,
                id,
                packet[12..20].to_vec(),
                port,
                packet[28..].to_vec(),
            )
        });
        let captured: Vec<_> = captured.collect();
        assert_eq!(captured, expected.collect::<Vec<_>>());
        assert!(captured.len() >= 4, "{name}");
    }
}

/// The comment of a packet is option 1, before its identifier.
#[test]
fn a_packet_that_stands_for_many_says_so() {
    let traffic = include_str!("../../../../scenarios/traffic.yaml");
    let of_cameras = |share: &str| {
        let (start, rest) = traffic.split_once("  people:").expect("people");
        let (_, rest) = rest.split_once("  cameras:").expect("cameras");
        let yaml = format!("{start}  cameras:{rest}").replace("\"0%\"", share);
        let people = "  people-arrive: {at: 1s, who: people, do: register, over: 5s}\n";
        let yaml = yaml.replace(people, "");
        let mut dataset = record(&yaml, ());
        dataset.files.remove("n3.pcapng").expect("a capture of N3")
    };
    let count = |file: &[u8], text: &str| {
        let length = u16::try_from(text.len()).unwrap().to_le_bytes();
        let option = [&[1, 0], &length, text.as_bytes()].concat();
        let parts = file.windows(option.len());
        parts.filter(|part| *part == option).count()
    };
    // Four cameras, from 3 s to 28 s.
    let (uplink, downlink) = (
        "stands for 100 packets with 135800 octets",
        "stands for 5 packets with 300 octets",
    );
    let examples = of_cameras("\"0%\"");
    assert_eq!(count(&examples, uplink), 4 * 26);
    assert_eq!(count(&examples, downlink), 4 * 26);
    // A burst of one packet is that packet, so there is nothing to say.
    let single = traffic.replace("packets: 2, octets: 200}", "packets: 1, octets: 200}");
    let single = single.replace("    traffic:", "    real_packets: \"0%\"\n    traffic:");
    let single = &record(&single, ()).files["n3.pcapng"];
    assert_eq!(count(single, "stands for 1 packets with 200 octets"), 0);
    let real = of_cameras("\"100%\"");
    assert_eq!(count(&real, uplink) + count(&real, downlink), 0);
}

#[test]
fn a_capture_names_the_nodes() {
    let dataset = record(PING, ());
    for (file, names) in [
        ("n2.pcapng", ["gnb-1", "amf"]),
        ("n3.pcapng", ["gnb-1", "upf"]),
        ("n4.pcapng", ["smf", "upf"]),
    ] {
        for name in names {
            let name = format!("{name}\0");
            let mut parts = dataset.files[file].windows(name.len());
            assert!(parts.any(|part| part == name.as_bytes()), "{file}: {name}");
        }
    }
}

/// The streams are told apart by TS 38.412 §7.
#[test]
fn messages_about_phones_have_a_stream_of_their_own() {
    let dataset = record(REGISTRATION, ());
    let packets = packets(&dataset.files["n2.pcapng"]);
    let streams: Vec<_> = packets.iter().map(|packet| packet.stream).collect();
    // Only NG Setup, a request and its answer, is not about a phone.
    assert_eq!(streams, [0, 0, 1, 1, 1, 1, 1, 1, 1, 1]);
}

#[test]
fn the_manifest_describes_every_other_file() {
    let dataset = record(PING, ());
    let scenario = Scenario::parse(PING).unwrap();

    let manifest = json(&dataset, "manifest.json");
    assert_eq!(manifest["format"], 1);
    assert_eq!(manifest["version"], VERSION);
    // `scripts/version-tests.sh` tests what comes after it.
    assert!(VERSION.starts_with(env!("CARGO_PKG_VERSION")));
    match VERSION.split_once('+') {
        Some((_, build)) => {
            let commit = manifest["commit"].as_str().unwrap();
            assert_eq!(build.trim_end_matches(".modified"), &commit[..12]);
        }
        None => assert_eq!(manifest.get("commit"), None),
    }
    assert_eq!(manifest["scenario"], scenario.hash());
    assert_eq!(manifest["seed"], 1);

    let listed = manifest["files"].as_object().unwrap();
    let names: Vec<_> = listed.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "events.parquet",
            "keys.json",
            "metrics.txt",
            "n1-decrypted.pcapng",
            "n1.pcapng",
            "n2.pcapng",
            "n3.pcapng",
            "n4.pcapng",
            "phones.parquet",
            "scenario.yaml",
            "validation.json"
        ]
    );
    assert_eq!(manifest["tables"]["schema"], 2);
    // The file itself has the versions too.
    let reader = SerializedFileReader::new(Bytes::from(dataset.files["events.parquet"].clone()));
    let metadata = reader.unwrap().metadata().file_metadata().clone();
    let writer = manifest["tables"]["parquet_writer"].as_str();
    assert_eq!(metadata.created_by(), writer);
    let pairs = metadata.key_value_metadata().unwrap();
    let schema = pairs.iter().find(|pair| pair.key == "rusty_core.schema");
    assert_eq!(schema.unwrap().value.as_deref(), Some("2"));
    let application = format!("rusty-core {VERSION}");
    for name in names.iter().filter(|name| name.ends_with(".pcapng")) {
        let mut start = dataset.files[*name].windows(application.len()).take(100);
        assert!(start.any(|part| part == application.as_bytes()), "{name}");
    }
    assert_eq!(dataset.files.len(), names.len() + 1);
    for (name, entry) in listed {
        let file = &dataset.files[name.as_str()];
        assert_eq!(entry["octets"], file.len(), "{name}");
        assert_eq!(entry["sha256"], hexadecimal(&Sha256::digest(file)));
    }
    let checksum = Sha256::digest(&dataset.files["manifest.json"]);
    assert_eq!(dataset.checksum, hexadecimal(&checksum));
    assert_eq!(dataset.files["scenario.yaml"], PING.as_bytes());
}

#[test]
fn the_same_scenario_and_seed_give_the_same_files() {
    let first = record(PING, ());
    let again = record(PING, ());
    assert_eq!(first.files, again.files);
    assert_eq!(first.checksum, again.checksum);

    let other = record(&PING.replace("seed: 1", "seed: 2"), ());
    assert_ne!(first.checksum, other.checksum);
    assert_ne!(first.files["n2.pcapng"], other.files["n2.pcapng"]);
}

#[test]
fn the_keys_of_phones_in_groups_are_exported() {
    let groups = include_str!("../../../../scenarios/two-groups.yaml");
    let keys = json(&record(groups, ()), "keys.json");
    let phones = keys["phones"].as_object().unwrap();
    assert_eq!(phones.len(), 50);
    for (phone, supi) in [
        ("people-1", "imsi-999700000000001"),
        ("sensors-30", "imsi-999700000001030"),
    ] {
        let expected = SimKeys::derive(1, supi.parse().unwrap());
        assert_eq!(phones[phone]["supi"], supi);
        assert_eq!(&octets(&phones[phone]["k"]), expected.k.as_bytes());
        assert_eq!(&octets(&phones[phone]["opc"]), expected.opc.as_bytes());
    }
}

/// The program writes `keys.json` piece by piece, so nothing else makes it look whole.
#[test]
fn the_keys_are_laid_out_as_other_json() {
    let open = REGISTRATION.replace("concealment: profile_a", "concealment: none");
    for yaml in [REGISTRATION, &open] {
        let dataset = record(yaml, ());
        let expected = serde_json::to_string_pretty(&json(&dataset, "keys.json")).unwrap();
        let written = std::str::from_utf8(&dataset.files["keys.json"]).unwrap();
        let written = written.strip_suffix('\n').unwrap();
        // Parsed objects have their fields in another order.
        let lines = |text: &str| {
            let lines = text
                .lines()
                .map(|line| line.trim_end_matches(',').to_owned());
            let mut lines: Vec<_> = lines.collect();
            lines.sort();
            lines
        };
        assert_eq!(lines(written), lines(&expected));
    }
}

#[test]
fn a_scenario_that_captures_nothing_still_has_its_events() {
    let yaml = without_export().replace("interfaces: [n2]", "interfaces: []");
    let dataset = record(&yaml, ());
    let names: Vec<_> = dataset.files.keys().copied().collect();
    assert_eq!(
        names,
        [
            "events.parquet",
            "manifest.json",
            "metrics.txt",
            "phones.parquet",
            "scenario.yaml",
            "validation.json"
        ]
    );
}

/// The scenario with these formats for its events.
fn with_tables(yaml: &str, formats: &str) -> String {
    let changed = yaml.replace("\ncapture:", &format!("\ncapture:\n  tables: [{formats}]"));
    assert_ne!(changed, yaml);
    changed
}

#[test]
fn a_scenario_can_choose_its_tables() {
    let choose = |formats| record(&with_tables(REGISTRATION, formats), ());
    let both = choose("jsonl, parquet");
    let default = record(REGISTRATION, ());
    for (formats, file, other, writer) in [
        ("parquet", "events.parquet", "events.jsonl", true),
        ("jsonl", "events.jsonl", "events.parquet", false),
        ("parquet", "phones.parquet", "phones.jsonl", true),
        ("jsonl", "phones.jsonl", "phones.parquet", false),
    ] {
        let one = choose(formats);
        assert_eq!(one.files[file], both.files[file]);
        assert_eq!(one.files.len(), both.files.len() - 2);
        assert_eq!(one.files.keys().eq(default.files.keys()), writer);
        let manifest = json(&one, "manifest.json");
        assert!(manifest["files"].get(file).is_some());
        assert_eq!(manifest["files"].get(other), None);
        assert_eq!(manifest["tables"]["schema"], 2);
        assert_eq!(manifest["tables"].get("parquet_writer").is_some(), writer);
        assert_eq!(one.checksum, choose(formats).checksum);
        assert_ne!(one.checksum, both.checksum);
    }
}

/// The rows of the JSONL file.
fn jsonl_rows(dataset: &Dataset<Vec<u8>>) -> Vec<Value> {
    lines(dataset, "events.jsonl")
}

fn lines(dataset: &Dataset<Vec<u8>>, file: &str) -> Vec<Value> {
    let text = std::str::from_utf8(&dataset.files[file]).unwrap();
    assert!(text.ends_with('\n'));
    text.lines()
        .map(|line| serde_json::from_str(line).expect("valid JSON"))
        .collect()
}

/// The rows of the Parquet file, in the form of those in the JSONL file.
fn rows(dataset: &Dataset<Vec<u8>>) -> Vec<Value> {
    parquet_rows(dataset, "events.parquet")
}

fn parquet_rows(dataset: &Dataset<Vec<u8>>, file: &str) -> Vec<Value> {
    let file = Bytes::from(dataset.files[file].clone());
    let reader = SerializedFileReader::new(file).expect("a Parquet file");
    let rows = reader.get_row_iter(None).unwrap();
    let rows = rows.map(|row| {
        let row = row.unwrap();
        let fields = row.get_column_iter().filter_map(|(name, field)| {
            let value = match field {
                Field::Null => return None,
                Field::ULong(number) => (*number).into(),
                Field::Str(text) if name == "data" || name == "values" => {
                    serde_json::from_str(text).unwrap()
                }
                Field::Str(text) => text.clone().into(),
                Field::Bytes(octets) if name == "octets" => hexadecimal(octets.data()).into(),
                other => panic!("{name} is {other:?}"),
            };
            Some((name.clone(), value))
        });
        Value::Object(fields.collect())
    });
    rows.collect()
}

/// Counts what the tables should have: each event, by what it is.
#[derive(Default)]
struct Events(Vec<(u64, Option<u64>, u64, &'static str)>);

impl Observer<AnyNode> for Events {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let kind = match &event.kind {
            EventKind::Input(Input::Start) => "started",
            EventKind::Input(Input::Message { .. }) => "received",
            EventKind::Input(Input::Timer(_)) => "timer_expired",
            EventKind::Lost(_) => "lost",
            EventKind::Sent { .. } => "sent",
            EventKind::TimerSet { .. } => "timer_set",
            EventKind::TimerCancelled { .. } => "timer_cancelled",
            EventKind::Reported(Event::Measured(_)) => "measured",
            EventKind::Reported(Event::Step(_)) => "step",
            EventKind::Reported(_) => "reported",
            EventKind::Fault { .. } => "fault",
        };
        let cause = event.cause.map(EventId::as_u64);
        let (id, time) = (event.id.as_u64(), event.time.as_nanos());
        self.0.push((id, cause, time, kind));
    }
}

#[test]
fn both_tables_have_every_event() {
    for scenario in [PING, FAULTS, MISBEHAVIOR] {
        let mut events = Events::default();
        let dataset = record(&with_tables(scenario, "jsonl, parquet"), &mut events);

        let rows = rows(&dataset);

        assert_eq!(jsonl_rows(&dataset), rows);
        assert_eq!(rows.len(), events.0.len());
        for (row, (id, cause, time, kind)) in rows.iter().zip(events.0) {
            assert_eq!(row["id"], id);
            assert_eq!(row["cause"].as_u64(), cause, "{row}");
            assert_eq!(row["time_ns"], time, "{row}");
            assert_eq!(row["kind"], kind, "{row}");
        }
    }
}

#[test]
fn the_tables_say_what_was_sent() {
    let dataset = record(PING, ());
    let rows = rows(&dataset);
    let sent = |interface: &str| -> Vec<_> {
        let is_sent = |row: &&Value| row["kind"] == "sent" && row["interface"] == interface;
        rows.iter().filter(is_sent).collect()
    };

    for (interface, file) in [("n3", "n3.pcapng"), ("n4", "n4.pcapng")] {
        let captured = captured(&dataset.files[file]).into_iter();
        let captured = captured.map(|(time, id, packet)| (time, id, hexadecimal(&packet[28..])));
        let in_table = sent(interface).into_iter().map(|row| {
            let octets = row["octets"].as_str().unwrap().to_owned();
            (
                row["time_ns"].as_u64().unwrap(),
                row["id"].as_u64().unwrap(),
                octets,
            )
        });
        assert!(captured.eq(in_table), "{interface}");
    }
    let n2 = packets(&dataset.files["n2.pcapng"]).into_iter();
    let n2 = n2.map(|packet| Value::from(hexadecimal(&packet.message)));
    assert!(n2.eq(sent("n2").iter().map(|row| row["octets"].clone())));

    let request = sent("n1")[0];
    assert_eq!(request["node"], "phone-1");
    assert_eq!(request["peer"], "gnb-1");
    assert_eq!(request["name"], "RegistrationRequest");
    assert_eq!(request["data"]["cause"], "MoSignalling");
    // The Registration Accept is encrypted, so nobody on the way can name it.
    assert!(sent("n1").iter().any(|row| row.get("name").is_none()));
    assert_eq!(sent("command")[0]["name"], "Register");
    assert_eq!(sent("nudm")[0]["name"], "GenerateAuthData");
    assert_eq!(sent("n6")[0]["octets"], sent("radio")[0]["octets"]);
    assert!(rows.iter().any(|row| row["name"] == "PhoneConnected"
        && row["node"] == "amf"
        && row["kind"] == "reported"));
}

/// What the network ends is a command to a function and not to the phone.
#[test]
fn the_tables_say_what_the_network_ended() {
    let steps = "timeline:
  close: {at: 4200ms, who: phone-1, do: network_close_session}
  remove: {at: 4500ms, who: phone-1, do: network_deregister}";
    let rows = rows(&record(&PING.replace("timeline:", steps), ()));
    let find = |node: &str, kind: &str, name: &str| {
        let wanted =
            |row: &&Value| row["node"] == node && row["kind"] == kind && row["name"] == name;
        rows.iter().find(wanted).expect("a row")
    };

    for (name, peer) in [("ReleaseSession", "smf"), ("Deregister", "amf")] {
        let command = find("timeline", "sent", name);
        assert_eq!(command["interface"], "command");
        assert_eq!(command["peer"], peer);
    }
    for node in ["amf", "phone-1"] {
        let left = find(node, "reported", "Deregistered");
        assert!(left["data"].to_string().contains("Removed"), "{left}");
    }
}

/// So whoever follows the causes finds the fault behind anything that it led to.
#[test]
fn the_tables_say_what_a_fault_did_and_led_to() {
    let rows = rows(&record(FAULTS, ()));
    let by_id: BTreeMap<_, _> = rows.iter().map(|row| (row["id"].as_u64(), row)).collect();
    let mut seen = BTreeSet::new();
    let mut led_to = BTreeSet::new();
    for found in &rows {
        if found["kind"] == "fault" {
            let fault = found["data"]["fault"].as_str().unwrap();
            seen.insert((fault, found["name"].as_str().unwrap()));
        }
        if let Some(cause) = by_id.get(&found["cause"].as_u64())
            && cause["kind"] == "fault"
        {
            led_to.insert((
                cause["name"].as_str().unwrap(),
                found["kind"].as_str().unwrap(),
            ));
        }
    }
    for fault in [
        ("broken-radio", "Changed"),
        ("crash", "Disconnected"),
        ("crash", "Restarted"),
        ("cut", "Disconnected"),
        ("double-n3", "Duplicated"),
        ("lossy-n2", "Dropped"),
        ("lost-setup", "Dropped"),
        ("slow-n4", "Delayed"),
    ] {
        assert!(seen.contains(&fault), "{fault:?} in {seen:?}");
    }
    for effect in [
        ("Changed", "received"),
        ("Delayed", "received"),
        ("Disconnected", "sent"),
        ("Duplicated", "received"),
        ("Restarted", "started"),
    ] {
        assert!(led_to.contains(&effect), "{effect:?} in {led_to:?}");
    }
}

/// The first row of this node with this name.
fn row<'a>(rows: &'a [Value], node: &str, name: &str) -> &'a Value {
    let mut found = rows.iter();
    let found = found.find(|row| row["node"] == node && row["name"] == name);
    found.unwrap_or_else(|| panic!("no row {name} of {node}"))
}

/// A second slice, and somebody who can take it away.
fn with_nssf() -> String {
    let changed = PING.replace("  slices: [\"1\"]", "  slices: [1, 2]\n  nssf: {}");
    assert_ne!(changed, PING);
    changed
}

/// Whoever follows the causes finds the step behind anything that phones and functions were told.
#[test]
fn the_tables_say_when_steps_begin_and_are_undone() {
    let yaml = with_nssf().replace(
        "timeline:",
        "timeline:
  away: {at: 2500ms, for: 1s, who: nssf, do: withdraw_slice, slice: 2}
  lossy: {at: 4s, for: 500ms, who: {interface: n6}, do: drop}",
    );
    let rows = rows(&record(&yaml, ()));
    let steps: Vec<_> = rows
        .iter()
        .filter(|row| row["kind"] == "step")
        .map(|row| {
            let text = |value: &Value| value.as_str().unwrap().to_owned();
            let millis = row["time_ns"].as_u64().unwrap() / 1_000_000;
            let data = &row["data"];
            assert!(
                row.get("cause").is_none() && row.get("label").is_none(),
                "{row}"
            );
            assert_eq!(data["fault"], data["step"] == "lossy");
            let who = [&row["node"], &row["name"], &data["step"]].map(text);
            (millis, who.join(" "))
        })
        .collect();
    let expected = [
        (1000, "timeline Began join"),
        (2000, "timeline Began connect"),
        (2500, "timeline Began away"),
        (3000, "timeline Began ping"),
        (3500, "nssf Undone away"),
        (4000, "timeline Began lossy"),
        (4000, "timeline Began ping-again"),
        (4500, "timeline Undone lossy"),
    ];
    assert_eq!(steps, expected.map(|(at, text)| (at, text.to_owned())));

    let by_id: BTreeMap<_, _> = rows.iter().map(|row| (row["id"].as_u64(), row)).collect();
    for (command, step) in [
        ("Register", "join"),
        ("OpenSession", "connect"),
        ("Ping", "ping"),
        ("Withdraw", "away"),
        ("Restore", "away"),
    ] {
        let sent = row(&rows, "timeline", command);
        assert_eq!(
            (&sent["kind"], &sent["interface"]),
            (&"sent".into(), &"command".into())
        );
        assert_eq!(
            by_id[&sent["cause"].as_u64()]["data"]["step"],
            step,
            "{command}"
        );
    }
    // Nothing arrives at the timeline, and it does not start.
    let of_timeline = rows.iter().filter(|row| row["node"] == "timeline");
    for row in of_timeline {
        assert!(
            ["step", "sent"].contains(&row["kind"].as_str().unwrap()),
            "{row}"
        );
    }
}

/// Whoever follows the causes also finds the round or the stage.
#[test]
fn the_tables_say_which_part_of_a_step_it_was() {
    let yaml = TWO_GROUPS.replace(
        "timeline:",
        "timeline:
  report: {at: 11s, who: {of: people, count: 3}, do: ping, every: 2s, times: 3}
  leave: {at: 17s, who: people, do: deregister, fault: true,
          stages: [{share: \"30%\"}, {share: \"100%\", wait: 1s}]}",
    );
    let yaml = yaml.replace("  at: 10s", "  at: 20s");
    let rows = rows(&record(&yaml, ()));
    let by_id: BTreeMap<_, _> = rows.iter().map(|row| (row["id"].as_u64(), row)).collect();
    let mut told: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
    for sent in rows.iter().filter(|row| row["interface"] == "command") {
        if sent["kind"] == "sent"
            && let Some(part) = by_id.get(&sent["cause"].as_u64())
        {
            let peers = told.entry(part["id"].as_u64()).or_default();
            peers.insert(sent["peer"].as_str().unwrap());
            let label = (part["data"]["step"] == "leave").then_some(&part["id"]);
            assert_eq!(sent.get("label"), label, "{sent}");
        }
    }
    let mut parts = Vec::new();
    let mut members = Vec::new();
    for row in &rows {
        let data = &row["data"];
        if row["kind"] != "step" || !["report", "leave"].contains(&data["step"].as_str().unwrap()) {
            continue;
        }
        assert!(row.get("cause").is_none(), "{row}");
        let own = &told[&row["id"].as_u64()];
        assert_eq!(data["members"], own.len(), "{row}");
        members.push(own);
        let number = data.get("round").or(data.get("stage"));
        let number = number.map_or(1, |number| number.as_u64().unwrap());
        parts.push((
            data["step"].as_str().unwrap(),
            row["name"].as_str().unwrap(),
            number,
        ));
    }
    let expected = [
        ("report", "Began", 1),
        ("report", "NextRound", 2),
        ("report", "NextRound", 3),
        ("leave", "Began", 1),
        ("leave", "NextStage", 2),
    ];
    assert_eq!(parts, expected);
    // Always the same phones do it again, and each one leaves once.
    assert_eq!(members[0].len(), 3);
    assert!(members[0] == members[1] && members[1] == members[2]);
    assert!(members[3].is_disjoint(members[4]));
}

/// `fault: true` marks what follows from any step.
#[test]
fn anything_can_be_a_fault() {
    let yaml = with_nssf().replace(
        "timeline:",
        "timeline:
  away: {at: 2500ms, for: 1s, who: nssf, do: withdraw_slice, slice: 2, fault: true}
  leave: {at: 4200ms, who: phone-1, do: deregister, fault: true}",
    );
    let rows = rows(&record(&yaml, ()));
    let said = |name: &str, step: &str| {
        let mut steps = rows.iter().filter(|row| row["kind"] == "step");
        let row = steps.find(|row| row["name"] == name && row["data"]["step"] == step);
        row.unwrap()["id"].clone()
    };
    for (node, name, step) in [
        ("timeline", "Withdraw", said("Began", "away")),
        ("timeline", "Restore", said("Undone", "away")),
        ("timeline", "Deregister", said("Began", "leave")),
        ("phone-1", "Deregistered", said("Began", "leave")),
        ("amf", "Deregistered", said("Began", "leave")),
    ] {
        assert_eq!(row(&rows, node, name)["label"], step, "{name} of {node}");
    }
    for name in ["Register", "OpenSession", "Ping"] {
        assert!(
            row(&rows, "timeline", name).get("label").is_none(),
            "{name}"
        );
    }
    assert!(rows.iter().all(|row| row["kind"] != "fault"));
}

/// Habits go on whatever delays or hides them, so the label of that is on nothing that they do afterwards.
#[test]
fn what_phones_do_by_habit_is_no_part_of_a_fault() {
    let traffic = "traffic: {
        ask: {every: 1s, uplink: {size: 1kB}, downlink: {size: 2kB}}, push: {every: 1s, downlink: {size: 2kB}}}";
    let one = format!("behaviors: {{work: {{lasts: 20s, {traffic}}}}}");
    let several = format!(
        "behaviors: {{work: {{lasts: 20s, {traffic}}}, rest: {{lasts: 20s}}}}
    habits: {{all-day: {{spend: {{work: 50%, rest: 50%}}}}}}"
    );
    let bots = format!(
        "behaviors: {{work: {{lasts: 20s, {traffic}}}, attack: {{lasts: 20s, misbehave: {{do: flood, every: 1s}}}}}}
    habits: {{all-day: {{spend: {{work: 50%, attack: 50%}}}}}}"
    );
    for (behaviors, has_turns) in [(&one, false), (&several, true), (&bots, true)] {
        for fault in [
            "{at: 500ms, for: 10s, who: {interface: n2}, do: delay, by: 200ms}",
            "{at: 500ms, for: 10s, who: {interface: n3}, do: delay, by: 200ms}",
            "{at: 5s, for: 10s, who: g, do: change_traffic, traffic: none, fault: true}",
        ] {
            let yaml = format!(
                "
format: 2
seed: 7
network: {{plmn: 999-70, slices: [\"1\"]}}
gnbs: {{town: {{id: 000001/24, tracking_area: \"000001\", inactivity_timer: 5s}}}}
phones: {{}}
groups:
  g:
    count: 10
    first_supi: imsi-999700000001001
    gnbs: [town]
    open_session_after: 1s
    {behaviors}
timeline:
  start: {{at: 1s, who: g, do: register, over: 1s}}
  fault: {fault}
capture: {{interfaces: []}}
stop: {{at: 1min}}
"
            );
            let rows = rows(&record(&yaml, ()));
            let of = |kind: &str, name: &str| {
                let rows = rows.iter();
                let rows = rows.filter(|row| row["kind"] == kind && row["name"] == name);
                rows.collect::<Vec<_>>()
            };
            let case = format!("{behaviors} {fault}");
            assert!(rows.iter().any(|row| row.get("label").is_some()), "{case}");
            let by_id = |id: &Value| {
                let row = rows.binary_search_by_key(&id.as_u64(), |row| row["id"].as_u64());
                row.map(|row| &rows[row])
            };
            let began = of("reported", "Behaves");
            assert!(began.len() >= if has_turns { 15 } else { 10 }, "{case}");
            for row in began {
                assert_eq!(row.get("label"), None, "{case} {row}");
                // That is why.
                let timer = by_id(&row["cause"]).unwrap();
                assert_eq!(timer["kind"], "timer_expired", "{case} {timer}");
                let set = by_id(&timer["cause"]).unwrap();
                assert_eq!(set.get("cause"), None, "{case} {set}");
            }
            let attacks = of("reported", "Misbehaves");
            assert_eq!(
                attacks.is_empty(),
                !std::ptr::eq(behaviors, &raw const bots),
                "{case}"
            );
            assert!(
                attacks.iter().all(|row| row.get("label").is_none()),
                "{case}"
            );
            // What the phones send, and what the host sends by itself. Only what the fault struck itself has a label.
            let sent = [of("reported", "BurstSent"), of("timer_expired", "Push")];
            for sent in sent {
                assert!(sent.len() > 50, "{case}");
                let labelled = sent.iter().find(|row| row.get("label").is_some());
                assert_eq!(labelled, None, "{case}");
            }
        }
    }
}

/// Phones with a place and with traffic of both kinds, until 70 s.
fn run_with_traffic(faults: &str) -> Vec<Value> {
    let yaml = format!(
            "
format: 2
seed: 7
network: {{plmn: 999-70, slices: [\"1\"]}}
radio: {{environment: urban_macro}}
gnbs: {{town: {{id: 000001/24, tracking_area: \"000001\", inactivity_timer: 5s, position: {{x: 0, y: 0}}}}}}
phones: {{}}
groups:
  g:
    count: 3
    first_supi: imsi-999700000001001
    gnbs: [town]
    area: {{from: {{x: 0, y: 0}}, to: {{x: 50, y: 50}}}}
    open_session_after: 1s
    traffic: {{ask: {{every: 1s, uplink: {{size: 1kB}}}}, push: {{every: 1s, downlink: {{size: 2kB}}}}}}
timeline:
  start: {{at: 1s, who: g, do: register}}
  quiet: {{at: 70s, who: g, do: change_traffic, traffic: none}}
  {faults}
capture: {{interfaces: []}}
stop: {{at: 80s}}
"
        );
    rows(&record(&yaml, ()))
}

/// What goes on by the clock is no part of a fault that came before it, or a short fault would have its label on nearly
/// everything until the end.
#[test]
fn what_goes_on_by_the_clock_is_no_part_of_an_earlier_fault() {
    let run = run_with_traffic;
    let late = run(
        "radio: {at: 0s, for: 3s, who: {interface: radio}, do: delay, by: 200ms}
  n3: {at: 0s, for: 3s, who: {interface: n3}, do: delay, by: 200ms}
  n4: {at: 0s, for: 12s, who: {interface: n4}, do: delay, by: 20ms}",
    );
    let named = |name: &'static str| {
        let rows = late.iter().filter(move |row| row["name"] == name);
        rows.filter(|row: &&Value| row["kind"] == "timer_set" || row["kind"] == "reported")
    };
    let goes_on = ["Burst", "Push", "Inactivity", "Heartbeat", "Measurement"];
    for name in goes_on
        .into_iter()
        .chain(["PeriodicUpdate", "BurstSent", "PhoneReleased"])
    {
        assert!(named(name).count() >= 3, "{name}");
        // The trail is still there.
        assert!(named(name).all(|row| row.get("cause").is_some()), "{name}");
        let labelled = named(name).find(|row| row.get("label").is_some());
        assert_eq!(labelled, None, "{name}");
    }
    // What a fault does to single messages, and what soon follows from that.
    for name in ["Registered", "SessionOpened"] {
        let labelled = named(name).filter(|row| row.get("label").is_some());
        assert!(labelled.count() >= 3, "{name}");
    }
    let time = |row: &Value| row["time_ns"].as_u64().unwrap();
    let last = late
        .iter()
        .filter(|row| row.get("label").is_some())
        .map(time)
        .max();
    assert!(last.unwrap() < 20_000_000_000, "{last:?}");

    // If the traffic is the fault, it has the label until the step is undone.
    let flood = run(
        "flood: {at: 20500ms, for: 10300ms, who: g, do: change_traffic, fault: true,
    traffic: {ask: {every: 1s, uplink: {size: 9kB}}, push: {every: 1s, downlink: {size: 9kB}}}}",
    );
    let began = flood
        .iter()
        .find(|row| row["name"] == "Began" && row["data"]["step"] == "flood");
    let began = began.unwrap()["id"].clone();
    for name in ["Burst", "Push"] {
        let set = flood
            .iter()
            .filter(|row| row["name"] == name && row["kind"] == "timer_set");
        let (during, others): (Vec<_>, _) =
            set.partition(|row| (20_500_000_000..30_800_000_000).contains(&time(row)));
        assert!(during.len() >= 30, "{name}");
        assert!(
            during.iter().all(|row| row["label"] == began),
            "{name} {during:?}"
        );
        let others: Vec<_> = others;
        assert!(others.len() >= 100, "{name}");
        let labelled = others.iter().find(|row| row.get("label").is_some());
        assert_eq!(labelled, None, "{name}");
    }
    for name in ["Inactivity", "Heartbeat", "Measurement"] {
        let set = flood
            .iter()
            .filter(|row| row["name"] == name && row["kind"] == "timer_set");
        assert_eq!(
            set.filter(|row| row.get("label").is_some()).count(),
            0,
            "{name}"
        );
    }

    let timers = |rows: &[Value], name: &str| -> Vec<Value> {
        let set = rows
            .iter()
            .filter(|row| row["name"] == name && row["kind"] == "timer_set");
        set.cloned().collect()
    };
    // Such traffic can make phones connect. What the gNB does by the clock then is no part of it.
    let wake = run(
        "wake: {at: 76500ms, who: g, do: change_traffic, fault: true,
    traffic: {ask: {every: 500ms, uplink: {size: 9kB}}}}",
    );
    let connected = timers(&wake, "Inactivity");
    let mut connected = connected.iter().filter(|row| time(row) > 76_500_000_000);
    let first = connected.next().unwrap();
    assert!(
        wake.iter()
            .any(|row| row["id"] == first["cause"] && row.get("label").is_some())
    );
    assert!(first.get("label").is_none(), "{first}");

    // The order of a stream comes so late that the host sends its first burst at once.
    let overdue = run("n3: {at: 0s, for: 4s, who: {interface: n3}, do: delay, by: 1500ms}");
    let (at_once, others): (Vec<_>, Vec<_>) = timers(&overdue, "Push")
        .into_iter()
        .partition(|row| row["expires_ns"] == row["time_ns"]);
    assert!(at_once.len() >= 3, "{at_once:?}");
    assert!(at_once.iter().all(|row| row.get("label").is_some()));
    assert!(others.len() >= 100);
    assert!(others.iter().all(|row| row.get("label").is_none()));
}

/// Two phones whose traffic the steps change.
fn run_with_steps(steps: &str) -> Vec<Value> {
    let yaml = format!(
            "
format: 2
seed: 7
network: {{plmn: 999-70, slices: [\"1\"]}}
gnbs: {{town: {{id: 000001/24, tracking_area: \"000001\", inactivity_timer: 5s}}}}
phones: {{}}
groups:
  g:
    count: 2
    first_supi: imsi-999700000001001
    gnbs: [town]
    open_session_after: 1s
    traffic: {{ask: {{every: 2s, uplink: {{size: 1kB}}}}, news: {{every: 3s, downlink: {{size: 1kB}}}}}}
timeline:
  start: {{at: 1s, who: g, do: register}}
  {steps}
capture: {{interfaces: []}}
stop: {{at: 60s}}
"
        );
    rows(&record(&yaml, ()))
}

/// Traffic that is a fault has the label of its step for as long as a phone has it, whatever happens in between.
#[test]
fn traffic_that_is_a_fault_keeps_the_label_of_its_step() {
    let evil = "do: change_traffic, traffic: {
    evil: {every: 1s, uplink: {size: 3kB}}, spam: {every: 1s, downlink: {size: 1kB}}}";
    let second = 1_000_000_000;
    for (case, [from, until], steps) in [
        ("alone", [10, 30], format!("x: {{at: 10s, for: 20s, who: g, fault: true, {evil}}}")),
        (
            "under another fault",
            [10, 30],
            format!(
                "x: {{at: 10s, for: 20s, who: g, fault: true, {evil}}}
  y: {{at: 15s, for: 5s, who: g, fault: true, {evil}}}"
            ),
        ),
        (
            "under a harmless step",
            [10, 30],
            format!(
                "x: {{at: 10s, for: 20s, who: g, fault: true, {evil}}}
  y: {{at: 15s, for: 5s, who: g, do: change_traffic, traffic: {{fine: {{every: 1s, uplink: {{size: 1kB}}}}}}}}"
            ),
        ),
        (
            "over a harmless step",
            [10, 20],
            format!(
                "fine: {{at: 5s, who: g, do: change_traffic, traffic: {{fine: {{every: 1s, uplink: {{size: 1kB}}}}}}}}
  x: {{at: 10s, for: 10s, who: g, fault: true, {evil}}}"
            ),
        ),
        (
            "ordered late",
            [10, 30],
            format!(
                "x: {{at: 10s, for: 20s, who: g, fault: true, {evil}}}
  late: {{at: 9900ms, for: 200ms, who: {{interface: n6}}, do: delay, by: 50ms}}"
            ),
        ),
        (
            "before the session",
            [1, 30],
            format!("x: {{at: 1500ms, for: 28500ms, who: g, fault: true, {evil}}}"),
        ),
        (
            "in a new session",
            [10, 30],
            format!(
                "x: {{at: 10s, for: 20s, who: g, fault: true, {evil}}}
  close: {{at: 15300ms, who: g, do: close_session}}
  open: {{at: 17300ms, who: g, do: open_session}}"
            ),
        ),
    ] {
        let rows = run_with_steps(&steps);
        let began = |step: &str| {
            let mut began = rows.iter().filter(|row| row["name"] == "Began");
            began
                .find(|row| row["data"]["step"] == step)
                .map(|row| row["id"].clone())
        };
        let (x, y) = (began("x"), began("y"));
        for name in ["Burst", "Push"] {
            let set = rows
                .iter()
                .filter(|row| row["kind"] == "timer_set" && row["name"] == name);
            let mut of_x = 0;
            for row in set {
                let time = row["time_ns"].as_u64().unwrap();
                // At these moments, both can happen.
                if [from, 15, 20, until].iter().any(|at| time == at * second) {
                    continue;
                }
                let is_hidden = y.is_some() && (15 * second..20 * second).contains(&time);
                let is_fault = (from * second..until * second).contains(&time);
                let expected = if is_hidden && case == "under another fault" {
                    y.as_ref()
                } else {
                    x.as_ref().filter(|_| is_fault && !is_hidden)
                };
                assert_eq!(row.get("label"), expected, "{case} {row}");
                of_x += usize::from(expected == x.as_ref());
            }
            assert!(of_x >= 15, "{case} {name} {of_x}");
        }
    }
}

/// The same happens, but `fault: false` leaves no mark.
#[test]
fn a_fault_can_belong_to_the_plan() {
    let steps = "timeline:
  bad: {at: 1500ms, who: phone-1, do: malformed, every: 10ms, times: 3}
  slow: {at: 0s, who: {interface: n2}, do: delay, by: 5ms}
  crash: {at: 3500ms, who: amf, do: restart}";
    let marked = PING.replace("timeline:", steps);
    let as_planned = marked.replace("times: 3}", "times: 3, fault: false}");
    let as_planned = as_planned.replace("by: 5ms}", "by: 5ms, fault: false}");
    let as_planned = as_planned.replace("restart}", "restart, fault: false}");
    let [marked, as_planned] = [marked, as_planned].map(|yaml| rows(&record(&yaml, ())));

    assert!(marked.iter().any(|row| row.get("label").is_some()));
    assert!(as_planned.iter().all(|row| row.get("label").is_none()));
    let count = |rows: &[Value], kind: &str| {
        let rows = rows
            .iter()
            .filter(|row| row["data"].get("fault").is_some_and(Value::is_string));
        rows.filter(|row| row["kind"] == kind).count()
    };
    assert_eq!(count(&marked, "step"), 0);
    assert_eq!(count(&as_planned, "fault"), 0);
    assert!(count(&marked, "fault") > 10);
    assert_eq!(count(&marked, "fault"), count(&as_planned, "step"));
    // Apart from the marks, the two are the same.
    let without_marks = |rows: Vec<Value>| -> Vec<_> {
        let rows = rows.into_iter().map(|mut row| {
            let fields = row.as_object_mut().unwrap();
            fields.remove("label");
            if ["fault", "step"].contains(&fields["kind"].as_str().unwrap()) {
                fields.remove("kind");
                fields.remove("data");
            }
            row
        });
        rows.collect()
    };
    assert_eq!(without_marks(marked), without_marks(as_planned));
}

/// The phone with such traffic can make the core do something to others. Their own traffic is no part of that.
#[test]
fn traffic_that_is_a_fault_leaves_others_alone() {
    let rows = run_with_steps(
        "x: {at: 10s, for: 15s, who: g-1, fault: true, do: change_traffic, traffic: {
    evil: {every: 1s, uplink: {size: 3kB}}, spam: {every: 1s, downlink: {size: 1kB}}}}
  f: {at: 5s, who: upf, do: restart}
  r: {at: 20500ms, who: upf, do: restart}",
    );
    let set = |name: &str| {
        let set = rows.iter().filter(|row| row["kind"] == "timer_set");
        set.filter(|row| row["name"] == name).collect::<Vec<_>>()
    };
    // By then, `g-1` has a data session again, and could tell the host that `spam` has ended.
    let is_late = |row: &&&Value| row["time_ns"].as_u64() > Some(32_000_000_000);
    let others = set("Burst").into_iter();
    let others: Vec<_> = others.filter(|row| row["node"] == "g-2").collect();
    let pushes = set("Push");
    let pushes: Vec<_> = pushes.iter().filter(|row| is_late(row)).copied().collect();
    assert!(others.iter().filter(is_late).count() >= 3);
    assert!(pushes.len() >= 3);
    for row in others.iter().chain(&pushes) {
        assert_eq!(row.get("label"), None, "{row}");
    }
}

/// Follows the causes of a complete table, while the recorder forgets what it needs no more. None of these scenarios
/// has traffic that is a fault, for which there is [another test](traffic_that_is_a_fault_keeps_the_label_of_its_step).
#[test]
fn labels_follow_the_causes() {
    // Also faults that strike the messages of phones that misbehave.
    let faults = "timeline:
  double: {at: 5s, do: duplicate, by: 10ms, who: {interface: radio}, chance: \"20%\"}
  late: {at: 5s, do: delay, by: 5ms, who: {interface: n2}, chance: \"20%\"}
  crash: {at: 12s, do: restart, who: amf}";
    let both = MISBEHAVIOR.replace("timeline:", faults);
    for (scenario, has_labels) in [
        (PING, false),
        (FAULTS, true),
        (MISBEHAVIOR, true),
        (&both, true),
    ] {
        let mut rows = rows(&record(scenario, ()));
        // They have none, because they are about more than their cause.
        rows.retain(|row| row["kind"] != "measured" || row.get("label").is_some());
        // The rows by number, each with its label.
        let mut known: BTreeMap<u64, (&Value, Option<u64>)> = BTreeMap::new();
        // For inputs that made a phone misbehave, the row that says so.
        let mut misbehaves = BTreeMap::new();
        for row in &rows {
            let id = row["id"].as_u64().unwrap();
            let expected = row["cause"].as_u64().and_then(|cause| {
                let (origin, label) = known[&cause];
                let injected = (origin["kind"] == "fault").then_some(cause);
                injected.or(misbehaves.get(&cause).copied()).or(label)
            });
            // What goes on by the clock ends the trail, unless it is due at once.
            let goes_on = row["kind"] == "timer_set"
                && row["expires_ns"].as_u64() > row["time_ns"].as_u64()
                && ["Burst", "Inactivity", "Heartbeat", "PeriodicUpdate"]
                    .contains(&row["name"].as_str().unwrap());
            let expected = expected.filter(|_| !goes_on);
            assert_eq!(row["label"].as_u64(), expected, "{row}");
            known.insert(id, (row, expected));
            if row["name"] == "Misbehaves" {
                misbehaves.insert(row["cause"].as_u64().unwrap(), id);
            }
        }
        let labels = rows.iter().filter(|row| row.get("label").is_some()).count();
        assert_eq!(labels > 0, has_labels);
    }
}

#[test]
fn labels_say_what_a_misbehaving_phone_led_to() {
    let rows = rows(&record(MISBEHAVIOR, ()));
    let by_id: BTreeMap<_, _> = rows.iter().map(|row| (row["id"].as_u64(), row)).collect();
    let mut led_to = BTreeSet::new();
    for row in rows.iter().filter(|row| row.get("label").is_some()) {
        let label = by_id[&row["label"].as_u64()];
        assert_eq!(label["name"], "Misbehaves");
        // No honest phone does anything because of the others.
        let is_phone = label["node"] == row["node"];
        let is_network = [
            "amf", "ausf", "udm", "smf", "upf", "gnb-1", "gnb-2", "internet",
        ]
        .contains(&row["node"].as_str().unwrap());
        assert!(is_phone || is_network, "{row}");
        led_to.insert((
            label["data"].as_str().unwrap(),
            row["node"].as_str().unwrap(),
        ));
    }
    for how in ["Replay", "Flood", "Malformed", "WrongKeys"] {
        assert!(led_to.contains(&(how, "amf")), "{led_to:?}");
    }
    assert!(led_to.contains(&("TakeOver", "gnb-1")), "{led_to:?}");
    // A phone that behaves again is like any other.
    for phone in ["flooder", "broken"] {
        let from = 40_000_000_000;
        let later = |row: &&Value| row["node"] == phone && row["time_ns"].as_u64() >= Some(from);
        let later: Vec<_> = rows.iter().filter(later).collect();
        assert!(later.len() > 10, "{phone}");
        assert!(later.iter().all(|row| row.get("label").is_none()));
    }
}

/// What arrives, expires or is cancelled is described where it was sent or set.
#[test]
fn rows_lead_to_the_one_with_the_content() {
    // The gNB lets the phone go between its data session and the pings.
    let area = "    tracking_area:";
    let impatient = PING.replace(area, &format!("    inactivity_timer: 1s\n{area}"));
    let impatient = impatient.replace("at: 3s", "at: 3500ms");
    let rows = rows(&record(&impatient, ()));
    let row = |id: &Value| rows.iter().find(|row| row["id"] == *id).expect("a row");
    let mut seen = [0; 3];
    for found in &rows {
        let (origin, number) = match found["kind"].as_str().unwrap() {
            "received" => (row(&found["cause"]), 0),
            "timer_expired" => {
                assert_eq!(found["timer"], found["cause"]);
                (row(&found["timer"]), 1)
            }
            "timer_cancelled" => (row(&found["timer"]), 2),
            _ => continue,
        };
        seen[number] += 1;
        let kind = if number == 0 { "sent" } else { "timer_set" };
        assert_eq!(origin["kind"], kind);
        assert!(found.get("octets").is_none() && found.get("data").is_none());
        if number == 0 {
            assert_eq!(origin["peer"], found["node"]);
            assert_eq!(origin["node"], found["peer"]);
            assert_eq!(origin["interface"], found["interface"]);
        } else {
            assert_eq!(origin["timer"], origin["id"]);
            assert_eq!(origin["node"], found["node"]);
        }
        if number == 1 {
            assert_eq!(origin["expires_ns"], found["time_ns"]);
        }
        if number != 2 {
            assert_eq!(origin.get("name"), found.get("name"));
        }
    }
    assert!(seen.iter().all(|&number| number > 0), "{seen:?}");
}

/// Other rows call nodes by number, and only these say which is which.
#[test]
fn each_start_says_the_number_of_the_node() {
    let rows = rows(&record(PING, ()));
    let started = rows.iter().filter(|row| row["kind"] == "started");
    let started: BTreeMap<_, _> = started
        .map(|row| {
            let node: NodeId = serde_json::from_value(row["data"]["number"].clone()).unwrap();
            (node, row["node"].as_str().unwrap().to_owned())
        })
        .collect();
    let simulation = Simulation::new(&Scenario::parse(PING).unwrap()).unwrap();
    // The timeline is no node that starts. It has the number 0.
    let mut names = simulation.names;
    assert_eq!(names.remove(&NodeId::new(0, 0)).unwrap(), "timeline");
    assert_eq!(started, names);
}

/// Whoever draws a run knows from this where the gNBs are, and how strong they are around them.
#[test]
fn a_gnb_with_a_place_starts_with_its_antenna() {
    let (gnbs, rest) = MOVING.split_once("groups:").unwrap();
    let (_, end) = rest.split_once("capture:").unwrap();
    let yaml = format!("{gnbs}timeline: {{}}\n\ncapture:{end}");
    let rows = rows(&record(&yaml, ()));
    let started = rows.iter().filter(|row| row["kind"] == "started");
    let antennas: BTreeMap<_, _> = started
        .filter(|row| row["data"].get("antenna").is_some())
        .map(|row| (row["node"].as_str().unwrap(), &row["data"]["antenna"]))
        .collect();
    let names: Vec<_> = antennas.keys().copied().collect();
    assert_eq!(names, ["east", "middle", "west"]);

    let antenna = antennas["middle"];
    assert_eq!(antenna["position"], json!({"x": 50_000, "y": 0}));
    assert_eq!(antenna["height"], 25);
    let coverage = antenna["coverage"].as_array().unwrap();
    let reach = |reach: &Value| {
        (
            reach["rsrp"].as_i64().unwrap(),
            reach["distance"].as_i64().unwrap(),
        )
    };
    let found: Vec<_> = coverage.iter().map(reach).collect();
    // In meters, computed from TR 38.901 §7.4.1 and §7.4.2 with a separate program in Python.
    let expected = [57, 94, 149, 239, 405, 707];
    let expected: Vec<_> = (7..)
        .zip(expected)
        .map(|(level, meters)| (level * -1000, meters * 100))
        .collect();
    assert_eq!(found, expected);
}

/// Takes the keys from a run that exports them, and looks for them in the same run
/// without that.
#[test]
fn no_file_has_a_key_unless_the_scenario_asks() {
    let mut sent = Sent::default();
    let exported = json(&record(REGISTRATION, &mut sent), "keys.json");
    let yaml = without_export().replace("\ncapture:", "\ncapture:\n  decrypted_n1: true");
    let dataset = record(&with_tables(&yaml, "jsonl, parquet"), ());

    assert!(!dataset.files.contains_key("keys.json"));
    assert!(dataset.files.contains_key("n1-decrypted.pcapng"));
    let phone = &exported["phones"]["phone-1"];
    let authentication = &exported["authentications"][0];
    let mut keys = vec![
        octets::<16>(&phone["k"]).to_vec(),
        octets::<16>(&phone["opc"]).to_vec(),
        octets::<16>(&authentication["k_nas_enc"]).to_vec(),
        octets::<16>(&authentication["k_nas_int"]).to_vec(),
        octets::<32>(&authentication["k_ausf"]).to_vec(),
        octets::<32>(&authentication["k_seaf"]).to_vec(),
        octets::<32>(&authentication["k_amf"]).to_vec(),
        octets::<32>(&exported["home_network_key"]["private_key"]).to_vec(),
    ];
    // Also shows that the exported K_AMF is the one that the core uses.
    let k_amf = KAmf::from_bytes(octets(&authentication["k_amf"]));
    let k_gnb = KGnb::derive(&k_amf, 0);
    assert!(sent.0.iter().any(|(_, _, message)| matches!(
        message,
        ngap::Message::InitialContextSetupRequest(request) if request.key.as_bytes() == k_gnb.as_bytes()
    )));
    keys.push(k_gnb.as_bytes().to_vec());

    for (name, file) in &dataset.files {
        let text = String::from_utf8_lossy(file);
        for key in &keys {
            let found = file.windows(key.len()).any(|octets| octets == key);
            assert!(!found && !text.contains(&hexadecimal(key)), "{name}");
            // As JSON writes octets that have no form of their own.
            let list = serde_json::to_string(key).unwrap();
            assert!(!text.contains(list.trim_matches(['[', ']'])), "{name}");
        }
    }
    // The Parquet file is compressed, so a search in it proves nothing.
    assert_eq!(rows(&dataset), jsonl_rows(&dataset));
    // The capture itself does not depend on the export.
    let with_export = record(REGISTRATION, ());
    assert_eq!(with_export.files["n2.pcapng"], dataset.files["n2.pcapng"]);
}

/// Uses nothing but the files, as somebody would who got them.
#[test]
fn the_exported_keys_open_every_encrypted_message() {
    keys_open_every_message(REGISTRATION);
}

#[test]
fn the_exported_keys_open_every_encrypted_message_after_eap() {
    keys_open_every_message(&REGISTRATION.replace(
        "gnb: gnb-1",
        "gnb: gnb-1\n    authentication: eap_aka_prime",
    ));
}

fn keys_open_every_message(scenario: &str) {
    let dataset = record(scenario, ());
    let keys = json(&dataset, "keys.json");
    assert_eq!(keys["ciphering"], "nea2");
    let mut current = None;
    let mut read = Vec::new();

    for packet in packets(&dataset.files["n2.pcapng"]) {
        let (nas, direction) = match decode(&packet.message) {
            ngap::Message::InitialUeMessage(message) => (message.nas, Direction::Uplink),
            ngap::Message::UplinkNasTransport(message) => (message.nas, Direction::Uplink),
            ngap::Message::DownlinkNasTransport(message) => (message.nas, Direction::Downlink),
            ngap::Message::InitialContextSetupRequest(message) => {
                (message.nas.expect("a NAS message"), Direction::Downlink)
            }
            _ => continue,
        };
        let envelope = match nas::Pdu::decode(&nas.0).unwrap() {
            nas::Pdu::Protected(envelope) => envelope,
            nas::Pdu::Plain(_) => {
                if let Ok(nas::Message::AuthenticationRequest(request)) =
                    nas::Message::decode(&nas.0)
                {
                    let rand = match request.challenge {
                        nas::AuthenticationChallenge::FiveGAka(challenge) => challenge.rand,
                        nas::AuthenticationChallenge::Eap(packet) => {
                            match eap::Message::read(&packet) {
                                Ok(eap::Message::ChallengeRequest(challenge)) => challenge.rand,
                                other => panic!("unexpected {other:?}"),
                            }
                        }
                    };
                    let rand = hexadecimal(&rand);
                    let mut all = keys["authentications"].as_array().unwrap().iter();
                    current = all.find(|keys| keys["rand"] == rand);
                }
                continue;
            }
        };
        let keys = current.expect("the keys of this challenge");
        let count = NasCount::new(0, envelope.sequence_number());
        let k_nas_int = KNasInt::from_bytes(octets(&keys["k_nas_int"]));
        let code = k_nas_int.nia2(count, direction, envelope.covered());
        assert_eq!(*code.as_bytes(), envelope.code());

        let mut payload = envelope.payload().to_vec();
        if envelope.header().is_ciphered() {
            let k_nas_enc = KNasEnc::from_bytes(octets(&keys["k_nas_enc"]));
            k_nas_enc.apply_nea2(count, direction, &mut payload);
            read.push(nas::Message::decode(&payload).expect("a readable message"));
        }
    }

    assert!(
        matches!(
            read[..],
            [
                nas::Message::SecurityModeComplete(_),
                nas::Message::RegistrationAccept(_),
                nas::Message::RegistrationComplete(_),
            ]
        ),
        "{read:?}"
    );
}

/// The files of a disk with this much space left, which take what fits.
struct Disk<'a>(&'a AtomicUsize);

impl Write for Disk<'_> {
    fn write(&mut self, octets: &[u8]) -> io::Result<usize> {
        let free = self.0.load(Ordering::Relaxed);
        let written = octets.len().min(free);
        self.0.store(free - written, Ordering::Relaxed);
        if written == 0 && !octets.is_empty() {
            return Err(io::ErrorKind::StorageFull.into());
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Wherever the space ends, there is an error and no manifest that says otherwise.
#[test]
fn a_full_disk_never_leaves_a_dataset_that_looks_complete() {
    let yaml = with_tables(REGISTRATION, "jsonl, parquet");
    let sizes: BTreeMap<_, _> = record(&yaml, ())
        .files
        .into_iter()
        .map(|(name, file)| (name, file.len()))
        .collect();
    let needed: usize = sizes.values().sum();
    let before_manifest = needed - sizes["manifest.json"];
    let scenario = Scenario::parse(&yaml).unwrap();

    for space in (0..needed).step_by(97).chain([needed - 1, needed]) {
        let free = AtomicUsize::new(space);
        let created = RefCell::new(Vec::new());
        let mut simulation = Simulation::new(&scenario).unwrap();
        let create = |name: &str| {
            created.borrow_mut().push(name.to_owned());
            Ok(Disk(&free))
        };
        let result = Recorder::new(
            &scenario,
            &yaml,
            simulation.names.clone(),
            simulation.addresses.clone(),
            create,
        )
        .and_then(|mut recorder| {
            let end = Time::ZERO.after(scenario.stop.at);
            simulation.sim.run_until(end, &mut recorder);
            recorder.finish(Some(&simulation))
        });

        assert_eq!(result.is_ok(), space == needed, "{space}");
        if let Err(error) = result {
            // It says why, whichever file it was, without words of the crate that mean nothing here.
            let text = error.to_string();
            assert!(text.contains("no storage space"), "{space}: {text}");
            assert!(!text.contains("External"), "{space}: {text}");
        }
        let has_manifest = created.borrow().iter().any(|name| name == "manifest.json");
        assert_eq!(has_manifest, space >= before_manifest, "{space}");
    }
}

/// Records copies of the events without the messages that nobody needs, and leaves out some events.
struct Copies<R> {
    recorder: R,
    needed: Needed,
    left_out: Range<u64>,
    missing: Option<Missing>,
}

impl<F: FnMut(&str) -> io::Result<Vec<u8>>> Observer<AnyNode> for Copies<Recorder<Vec<u8>, F>> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if self.left_out.contains(&event.id.as_u64()) {
            match &mut self.missing {
                Some(missing) => missing.add(event),
                None => self.missing = Some(Missing::new(event)),
            }
            return;
        }
        if let Some(missing) = self.missing.take() {
            self.needed.missed(missing.last_event());
            self.recorder.missed(missing);
        }
        let is_needed = self.needed.message(event);
        let copy = event.to_owned_with(|message| {
            if is_needed {
                message.clone()
            } else {
                Message::N2Lost
            }
        });
        self.recorder.event(&copy.get());
    }
}

fn record_copies(yaml: &str, left_out: Range<u64>) -> Dataset<Vec<u8>> {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let (names, addresses) = (simulation.names.clone(), simulation.addresses.clone());
    let recorder = Recorder::new(&scenario, yaml, names, addresses, |_| Ok(Vec::new()));
    let mut copies = Copies {
        recorder: recorder.unwrap(),
        needed: Needed::default(),
        left_out,
        missing: None,
    };
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut copies);
    copies.recorder.finish(Some(&simulation)).unwrap()
}

/// If a fault struck a message, the row of its arrival needs it, or if a limit split it.
#[test]
fn copies_of_events_give_the_same_dataset() {
    let traffic = include_str!("../../../../scenarios/traffic.yaml");
    let moving = include_str!("../../../../scenarios/moving-phones.yaml");
    let crowded = include_str!("../../../../scenarios/crowded-cell.yaml");
    let busy = include_str!("../../../../scenarios/busy-core.yaml");
    let limited = [crowded, busy];
    let others = [REGISTRATION, PING, FAULTS, MISBEHAVIOR, traffic, moving];
    for yaml in others.into_iter().chain(limited) {
        let copied = record_copies(yaml, 0..0).checksum;
        assert_eq!(copied, record(yaml, ()).checksum, "{yaml}");
    }
}

/// What was under way at the time still gets its name when it arrives.
#[test]
fn the_dataset_says_which_events_are_missing() {
    let yaml = with_tables(PING, "jsonl");
    let all = jsonl_rows(&record(&yaml, ()));
    let count = all.len();
    for (first, last) in [(20, 21), (30, 60), (100, 140)] {
        let ids = |row: &Value| row["id"].as_u64().unwrap();
        let left_out = ids(&all[first])..ids(&all[last]) + 1;
        let dataset = record_copies(&yaml, left_out);
        let mut expected = all.clone();
        expected.drain(first..=last);
        assert_eq!(jsonl_rows(&dataset), expected);
        let missing = json!([{
            "first_event": all[first]["id"],
            "last_event": all[last]["id"],
            "events": last - first + 1,
            "from_ns": all[first]["time_ns"],
            "until_ns": all[last]["time_ns"],
        }]);
        assert_eq!(json(&dataset, "manifest.json")["missing"], missing);
        assert!(last < count);
    }
    let whole = record(&yaml, ());
    assert_eq!(json(&whole, "manifest.json")["missing"], Value::Null);
}

#[test]
fn the_table_of_phones_says_what_each_one_is() {
    let scenario = include_str!("../../../../scenarios/mixed-group.yaml");
    let alone = "phones:\n  alone: {supi: imsi-999700000009999, gnb: hill}\n";
    let scenario = scenario.replace("phones: {}\n", alone);
    let scenario = scenario.replace("at: 5min", "at: 20s");
    let scenario = scenario.replace("over: 1min", "over: 10s");
    let scenario = scenario.replace("real_packets: \"10%\"", "real_packets: \"50%\"");
    let scenario = scenario.replace("at: 7min", "at: 40s");
    let dataset = record(&with_tables(&scenario, "parquet, jsonl"), ());
    let phones = lines(&dataset, "phones.jsonl");
    assert_eq!(phones, parquet_rows(&dataset, "phones.parquet"));

    let supi = "imsi-999700000009999";
    assert_eq!(phones[0], json!({ "phone": "alone", "supi": supi }));
    let names = phones[1..].iter().map(|phone| phone["phone"].clone());
    let expected = (1..=30).map(|number| json!(format!("village-{number}")));
    assert!(names.eq(expected));
    let count = |profile: &str| {
        let own = phones.iter().filter(|phone| phone["profile"] == profile);
        own.count()
    };
    assert_eq!(["resident", "camera", "meter"].map(count), [21, 6, 3]);

    // What it says is what the phones do.
    let events = rows(&dataset);
    for phone in &phones[1..] {
        let own = events.iter().filter(|row| row["node"] == phone["phone"]);
        let own: Vec<_> = own.collect();
        let has = |name: &str| own.iter().any(|row| row["name"] == name);
        let is_resident = phone["profile"] == "resident";
        let leaves = own
            .iter()
            .any(|row| row["kind"] == "received" && row["name"] == "SwitchOff");
        assert_eq!(leaves, is_resident, "{phone}");
        assert!(has("SessionOpened"), "{phone}");
        assert_eq!(phone["group"], "village");
        // Each burst of a camera has more than one packet.
        if phone["profile"] == "camera" {
            let stands_for_many = own
                .iter()
                .any(|row| row["data"].get("stands_for").is_some());
            assert_eq!(phone["values"]["real_packets"], !stands_for_many);
        }
    }
}

/// A dataset can be understood and repeated without knowing what is in a preset.
#[test]
fn a_dataset_has_the_values_of_presets() {
    let yaml = include_str!("../../../../scenarios/traffic.yaml");
    let yaml = with_tables(yaml, "parquet, jsonl").replace("at: 30s", "at: 12s");
    let dataset = record(&yaml, ());
    assert_eq!(dataset.files["scenario.yaml"], yaml.as_bytes());
    let full = String::from_utf8(dataset.files["scenario-full.yaml"].clone()).unwrap();
    assert!(!full.contains("preset:"), "{full}");
    let again = record(&full, ());
    assert!(!again.files.contains_key("scenario-full.yaml"));
    for (name, file) in &again.files {
        let is_about_the_file =
            ["scenario.yaml", "manifest.json"].contains(&&**name) || name.ends_with(".pcapng");
        assert!(is_about_the_file || dataset.files[name] == *file, "{name}");
    }
    let hash = |dataset| json(dataset, "manifest.json")["scenario"].clone();
    assert_eq!(hash(&dataset), hash(&again));

    let phones = lines(&dataset, "phones.jsonl");
    let preset = |group: &str| {
        let phone = phones.iter().find(|phone| phone["group"] == group);
        phone.unwrap()["preset"].clone()
    };
    assert_eq!(preset("people"), "simple_phone/1");
    assert_eq!(preset("cameras"), "simple_camera/1");
    assert_eq!(preset("meters"), Value::Null);

    let without = record(PING, ());
    assert!(!without.files.contains_key("scenario-full.yaml"));
}

#[test]
fn both_tables_of_phones_get_those_that_were_added() {
    let yaml = with_tables(PING, "parquet, jsonl");
    let start = OpenScenario::parse(&yaml).unwrap();
    let crowd = "groups: {crowd: {count: 2, first_supi: imsi-999700000000910, gnbs: [gnb-1], \
                 profile: simple_phone/1}}";
    let grown = start.add(crowd, Duration::ZERO).unwrap().grown.scenario();
    let start = start.scenario();
    let (names, addresses) = (BTreeMap::new(), BTreeMap::new());
    let create = |_: &str| Ok(Vec::new());
    let mut recorder = Recorder::new(&start, &yaml, names, addresses, create).unwrap();

    recorder.changed(1, "{}", &start, &grown).unwrap();
    let dataset = recorder.finish(None).unwrap();

    let phones = lines(&dataset, "phones.jsonl");
    let names: Vec<_> = phones.iter().map(|phone| &phone["phone"]).collect();
    assert_eq!(names, ["phone-1", "crowd-1", "crowd-2"]);
    assert_eq!(phones[1]["preset"], "simple_phone/1");
    assert_eq!(phones, parquet_rows(&dataset, "phones.parquet"));
}

/// Whoever has a slow contract, and nobody else, gets less than what was sent to it.
#[test]
fn the_table_of_phones_says_who_has_which_contract() {
    let yaml = include_str!("../../../../scenarios/contracts.yaml");
    // Without the policy, the contract alone decides.
    let steps = yaml.lines().filter(|line| !line.starts_with("  slow: "));
    let yaml: String = steps.flat_map(|line| [line, "\n"]).collect();
    let dataset = record(&yaml, ());
    let phones = parquet_rows(&dataset, "phones.parquet");
    let events = rows(&dataset);
    let limited = events.iter().filter(|row| row["kind"] == "limit");
    assert!(limited.count() > 0);
    for phone in &phones {
        let name = "TrafficReceived";
        let own = events
            .iter()
            .filter(|row| row["node"] == phone["phone"] && row["name"] == name);
        let mut packets = own.map(|row| row["data"]["amount"]["packets"].as_u64());
        let gets_all = packets.all(|packets| packets == Some(1000));
        assert_eq!(phone["values"]["contract"] == "fast", gets_all, "{phone}");
    }
    assert_eq!(phones.len(), 10);
}

/// Whoever has used up the data of the contract loses all traffic at the UPF, or what is more than the lower rate.
#[test]
fn the_dataset_says_whose_data_is_used_up() {
    let yaml = include_str!("../../../../scenarios/included-data.yaml");
    let fixed = record(yaml, ());
    let mut phones = parquet_rows(&fixed, "phones.parquet").into_iter();
    // Nothing is drawn, and the scenario says the time.
    assert!(phones.all(|phone| phone["values"]["first_renewal"].is_null()));
    let yaml = yaml.replace("first_renewal: 45s", "first_renewal: random");
    let dataset = record(&yaml, ());
    let mut monthly = 0;
    for phone in parquet_rows(&dataset, "phones.parquet") {
        let values = &phone["values"];
        let drawn = values["first_renewal"].as_u64();
        assert_eq!(drawn.is_some(), values["contract"] == "monthly", "{phone}");
        // 720 hours.
        assert!(drawn.is_none_or(|nanos| nanos < 2_592_000_000_000_000));
        monthly += usize::from(drawn.is_some());
    }
    assert_eq!(monthly, 2);
    let events = rows(&dataset);
    let limits = events.iter().filter(|row| row["kind"] == "limit");
    let mut found = BTreeSet::new();
    for row in limits {
        assert_eq!(
            (&row["name"], &row["node"]),
            (&json!("Dropped"), &json!("upf"))
        );
        let data = &row["data"];
        assert_eq!(data["slice"], "1");
        assert!(data["steps"].is_null());
        assert!(data["session"].as_u64().is_some());
        assert!(data["amount"]["packets"].as_u64() > Some(0));
        let text = |key: &str| data[key].as_str().unwrap().to_owned();
        found.insert((text("limit"), text("way")));
    }
    let expected = [
        ("IncludedData", "Downlink"),
        ("IncludedData", "Uplink"),
        ("SessionRate", "Downlink"),
    ];
    // What a stopped phone asks for never reaches the server, so hardly anything comes back.
    let expected = expected.map(|(limit, way)| (limit.to_owned(), way.to_owned()));
    assert!(found.is_subset(&expected.into()), "{found:?}");
    assert!(found.contains(&("IncludedData".to_owned(), "Uplink".to_owned())));
    assert!(found.contains(&("SessionRate".to_owned(), "Downlink".to_owned())));
}
