//! Records whole runs and reads the files back.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, Write};

use rusty_core_codec::{nas, ngap};
use rusty_core_crypto::{
    Direction, NasCount,
    key::{KAmf, KGnb, KNasEnc, KNasInt},
};
use rusty_core_dataset::{Dataset, Recorder};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, SimKeys, Simulation, Timer};
use serde_json::Value;
use sha2::{Digest, Sha256};

const REGISTRATION: &str = include_str!("../../../../scenarios/one-registration.yaml");
const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");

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
        &simulation.names,
        &simulation.addresses,
        |_| Ok(Vec::new()),
    );
    let mut observers = (recorder.expect("memory can be written"), watch);
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut observers);
    observers.0.finish().expect("memory can be written")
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

/// The time, the identifier and the octets of every packet in a capture.
fn captured(mut file: &[u8]) -> Vec<(u64, u64, Vec<u8>)> {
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
        let options = &block[28 + packet.len().next_multiple_of(4)..];
        assert_eq!(options[..4], [5, 0, 8, 0]);
        packets.push((
            u64::from(four(block, 12)) << 32 | u64::from(four(block, 16)),
            u64::from_le_bytes(options[4..12].try_into().unwrap()),
            packet.to_vec(),
        ));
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
    let dataset = record(REGISTRATION, ());
    let scenario = Scenario::parse(REGISTRATION).unwrap();

    let manifest = json(&dataset, "manifest.json");
    assert_eq!(manifest["format"], 1);
    assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(manifest["scenario"], scenario.hash());
    assert_eq!(manifest["seed"], 1);

    let listed = manifest["files"].as_object().unwrap();
    let names: Vec<_> = listed.keys().map(String::as_str).collect();
    assert_eq!(names, ["keys.json", "n2.pcapng", "scenario.yaml"]);
    assert_eq!(dataset.files.len(), names.len() + 1);
    for (name, entry) in listed {
        let file = &dataset.files[name.as_str()];
        assert_eq!(entry["octets"], file.len(), "{name}");
        assert_eq!(entry["sha256"], hexadecimal(&Sha256::digest(file)));
    }
    let checksum = Sha256::digest(&dataset.files["manifest.json"]);
    assert_eq!(dataset.checksum, hexadecimal(&checksum));
    assert_eq!(dataset.files["scenario.yaml"], REGISTRATION.as_bytes());
}

#[test]
fn the_same_scenario_and_seed_give_the_same_files() {
    let first = record(REGISTRATION, ());
    let again = record(REGISTRATION, ());
    assert_eq!(first.files, again.files);
    assert_eq!(first.checksum, again.checksum);

    let other = record(&REGISTRATION.replace("seed: 1", "seed: 2"), ());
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

#[test]
fn a_scenario_that_records_nothing_still_says_what_ran() {
    let yaml = without_export().replace("interfaces: [n2]", "interfaces: []");
    let dataset = record(&yaml, ());
    let names: Vec<_> = dataset.files.keys().copied().collect();
    assert_eq!(names, ["manifest.json", "scenario.yaml"]);
}

/// Takes the keys from a run that exports them, and looks for them in the same run
/// without that.
#[test]
fn no_file_has_a_key_unless_the_scenario_asks() {
    let mut sent = Sent::default();
    let exported = json(&record(REGISTRATION, &mut sent), "keys.json");
    let dataset = record(&without_export(), ());

    assert!(!dataset.files.contains_key("keys.json"));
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
        }
    }
    // The capture itself does not depend on the export.
    let with_export = record(REGISTRATION, ());
    assert_eq!(with_export.files["n2.pcapng"], dataset.files["n2.pcapng"]);
}

/// Uses nothing but the files, as somebody would who got them.
#[test]
fn the_exported_keys_open_every_encrypted_message() {
    let dataset = record(REGISTRATION, ());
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
                    let rand = hexadecimal(&request.rand);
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
struct Disk<'a>(&'a RefCell<usize>);

impl Write for Disk<'_> {
    fn write(&mut self, octets: &[u8]) -> io::Result<usize> {
        let mut free = self.0.borrow_mut();
        let written = octets.len().min(*free);
        *free -= written;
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
    let sizes: BTreeMap<_, _> = record(REGISTRATION, ())
        .files
        .into_iter()
        .map(|(name, file)| (name, file.len()))
        .collect();
    let needed: usize = sizes.values().sum();
    let before_manifest = needed - sizes["manifest.json"];
    let scenario = Scenario::parse(REGISTRATION).unwrap();

    for space in (0..needed).step_by(97).chain([needed - 1, needed]) {
        let free = RefCell::new(space);
        let created = RefCell::new(Vec::new());
        let mut simulation = Simulation::new(&scenario).unwrap();
        let create = |name: &str| {
            created.borrow_mut().push(name.to_owned());
            Ok(Disk(&free))
        };
        let result = Recorder::new(
            &scenario,
            REGISTRATION,
            &simulation.names,
            &simulation.addresses,
            create,
        )
        .and_then(|mut recorder| {
            let end = Time::ZERO.after(scenario.stop.at);
            simulation.sim.run_until(end, &mut recorder);
            recorder.finish()
        });

        assert_eq!(result.is_ok(), space == needed, "{space}");
        let has_manifest = created.borrow().iter().any(|name| name == "manifest.json");
        assert_eq!(has_manifest, space >= before_manifest, "{space}");
    }
}
