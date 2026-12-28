//! Records a core with a phone outside, and looks for what must not be in the files.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::net::Ipv4Addr;
use std::time::Duration;

use bytes::Bytes;
use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::record::Field;
use rusty_core_amf as amf;
use rusty_core_codec::nas::GmmCause;
use rusty_core_dataset::{Dataset, Recorder};
use rusty_core_scenario::{Configuration, KeyFile};
use rusty_core_setup::{AMF, AnyNode, Between, LiveCore, Message};
use rusty_core_sim::{Outbound, Seed, Sim};
use rusty_core_ue::Command;
use serde_json::Value;

#[path = "../../setup/tests/radio/mod.rs"]
mod radio;

use radio::{GNB, open_session, ping};

type Core = LiveCore<Seed>;

const SUPI: &str = "imsi-999700000000021";
/// The subscriber as NAS writes it (TS 24.501 §9.11.3.4), and as it could be in a text.
const FORMS: [&[u8]; 4] = [
    &[0, 0, 0, 0, 0x12],
    b"0000000021",
    b"0000000012",
    b"999700000000021",
];
/// What the ping of a phone holds: its address, and that of whom it is for.
const HOST: [u8; 4] = [198, 51, 100, 1];
const GNB_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 33);

/// Has the events in each format, so that a search sees all that a recording can hold.
const BOTH: &str = ", tables: [jsonl, parquet]";

/// Records a phone that registers without concealing who it is, and pings a host.
fn record(capture: &str) -> Dataset<Vec<u8>> {
    let yaml = format!(
        "format: 1
network: {{plmn: 999-70, slices: [1], ciphering: nea0}}
n3: {{address: 192.0.2.7}}
capture: {{interfaces: [n2, n3, n4]{capture}}}
"
    );
    let keys = format!(
        "format: 1
subscribers:
  - {{supi: imsi-999700000000000, k: {0}, opc: {0}}}
  - {{supi: imsi-999700000000002, k: {0}, opc: {0}}}
  - {{supi: {SUPI}, k: {0}, opc: {0}}}
",
        "00112233445566778899001122334455"
    );
    let configuration = Configuration::parse(&yaml).unwrap();
    let keys = KeyFile::parse(&keys, &configuration).unwrap();
    let mut core = Core::new(&configuration, &keys, Seed(1), 1_800_000_000).unwrap();
    let subscribers = keys.subscribers.keys().copied();
    let mut recorder = Recorder::live(
        &configuration,
        &yaml,
        subscribers,
        core.names.clone(),
        core.addresses.clone(),
        |_| Ok(Vec::new()),
    )
    .unwrap();
    let mut radio = radio::radio(&configuration, &keys, SUPI, GNB_ADDRESS);

    run(&mut core.sim, &mut radio, &mut recorder);
    for command in [Command::Register, open_session(), ping()] {
        radio::tell(&mut radio, command);
        run(&mut core.sim, &mut radio, &mut recorder);
    }
    assert_eq!(radio::phone(&radio).answered_pings(), 1);
    // The core names it in what an operator says too.
    let command = Message::AmfCommand(amf::Command::Deregister {
        supi: SUPI.parse().unwrap(),
        cause: GmmCause::ServicesNotAllowed,
    });
    core.sim.send(AMF, AMF, command, &mut recorder);
    run(&mut core.sim, &mut radio, &mut recorder);
    recorder.finish(None).unwrap()
}

/// Runs both for half a second, and carries their messages.
fn run(
    core: &mut Sim<AnyNode, Between, Seed>,
    radio: &mut Sim<AnyNode, Between>,
    recorder: &mut Recorder<Vec<u8>, impl FnMut(&str) -> std::io::Result<Vec<u8>>>,
) {
    for _ in 0..500 {
        let now = radio.now().after(Duration::from_millis(1));
        radio.run_until(now, &mut ());
        for Outbound { to, message, .. } in radio.take_outbound() {
            let peer = match message {
                Message::N2(_) => Core::n2_peer(0),
                _ => Core::n3_peer(GNB_ADDRESS),
            };
            core.send(peer, to, message, recorder);
        }
        core.run_until(now, recorder);
        for Outbound { from, message, .. } in core.take_outbound() {
            radio.send(from, GNB, message, &mut ());
        }
    }
}

/// Everything in a dataset, without compression and other ways to write octets.
fn contents(dataset: &Dataset<Vec<u8>>) -> Vec<(String, Vec<u8>)> {
    let mut contents = Vec::new();
    for (name, file) in &dataset.files {
        contents.push(((*name).to_owned(), file.clone()));
    }
    let text = std::str::from_utf8(&dataset.files["events.jsonl"]).unwrap();
    for line in text.lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        if let Some(octets) = row["octets"].as_str() {
            let octets = octets.as_bytes().chunks(2).map(|digits| {
                u8::from_str_radix(std::str::from_utf8(digits).unwrap(), 16).unwrap()
            });
            contents.push((format!("events.jsonl {}", row["name"]), octets.collect()));
        }
        lists(&row["data"], &mut contents);
    }
    let parquet = Bytes::from(dataset.files["events.parquet"].clone());
    let parquet = SerializedFileReader::new(parquet).unwrap();
    for row in parquet.get_row_iter(None).unwrap() {
        for (column, field) in row.unwrap().get_column_iter() {
            let octets = match field {
                Field::Str(text) => text.clone().into_bytes(),
                Field::Bytes(octets) => octets.data().to_vec(),
                _ => continue,
            };
            contents.push((format!("events.parquet {column}"), octets));
        }
    }
    contents
}

/// Octets that are lists of numbers in JSON.
fn lists(value: &Value, contents: &mut Vec<(String, Vec<u8>)>) {
    match value {
        Value::Array(values) => {
            let octets = values.iter().map(|it| u8::try_from(it.as_u64()?).ok());
            if let Some(octets) = octets.collect() {
                contents.push(("events.jsonl list".to_owned(), octets));
            }
            for value in values {
                lists(value, contents);
            }
        }
        Value::Object(fields) => {
            for value in fields.values() {
                lists(value, contents);
            }
        }
        _ => {}
    }
}

/// Where this is.
fn places(dataset: &Dataset<Vec<u8>>, part: &[u8]) -> Vec<String> {
    let contents = contents(dataset).into_iter();
    let mut places: Vec<_> = contents
        .filter(|(_, octets)| octets.windows(part.len()).any(|found| found == part))
        .map(|(place, _)| place)
        .collect();
    places.dedup();
    places
}

#[test]
fn no_configured_identity_is_in_a_recording() {
    // Shows that the search finds them.
    let real = record(&format!("{BOTH}, real_identities: true"));
    let in_nas = places(&real, FORMS[0]);
    for place in [
        "n2.pcapng",
        "events.jsonl \"InitialUeMessage\"",
        "events.parquet octets",
    ] {
        assert!(in_nas.iter().any(|it| it == place), "{in_nas:?}");
    }
    let in_text = places(&real, FORMS[3]);
    assert_eq!(in_text, ["events.jsonl", "events.parquet data"]);

    let dataset = record(BOTH);
    for form in FORMS {
        assert_eq!(places(&dataset, form), [""; 0]);
    }
    // 0 and 2 are taken. Strangers would be 1.
    let other = places(&dataset, b"imsi-999700000000003");
    assert_eq!(other, ["events.jsonl", "events.parquet data"]);
    let in_nas = places(&dataset, &[0, 0, 0, 0, 0x30]);
    assert!(in_nas.iter().any(|it| it == "n2.pcapng"), "{in_nas:?}");

    for (dataset, is_replaced) in [(&real, false), (&dataset, true)] {
        let manifest: Value = serde_json::from_slice(&dataset.files["manifest.json"]).unwrap();
        let found = &manifest["replaced_identities"];
        assert_eq!(found.as_bool().unwrap_or(false), is_replaced);
        assert_eq!(manifest["hidden_user_packets"], true);
    }
}

#[test]
fn user_packets_are_recorded_only_on_request() {
    let hidden = record(BOTH);
    let shown = record(&format!("{BOTH}, user_packets: true"));
    let with_packets = places(&shown, &HOST);
    for place in [
        "n3.pcapng",
        "events.jsonl \"Data\"",
        "events.parquet octets",
    ] {
        assert!(
            with_packets.iter().any(|it| it == place),
            "{with_packets:?}"
        );
    }
    assert_eq!(places(&hidden, &HOST), [""; 0]);
    // Lengths, tunnels and times are the same.
    assert_eq!(
        hidden.files["n3.pcapng"].len(),
        shown.files["n3.pcapng"].len()
    );
    let manifest: Value = serde_json::from_slice(&shown.files["manifest.json"]).unwrap();
    assert!(manifest.get("hidden_user_packets").is_none());
}

/// A core for radios outside has no scenario that says what should happen.
#[test]
fn only_the_recording_of_a_live_core_is_checked() {
    let dataset = record(BOTH);

    let report: Value = serde_json::from_slice(&dataset.files["validation.json"]).unwrap();
    assert_eq!(report["valid"], true, "{report}");
    let result = |check: &str| report["checks"][check]["result"].clone();
    assert_eq!(result("recording"), "passed");
    for check in ["steps", "faults", "outcome"] {
        assert_eq!(result(check), "not_checked", "{check}");
    }
}

#[test]
fn a_configuration_can_choose_the_tables() {
    for (capture, parquet, jsonl) in [
        ("", true, false),
        (", tables: [parquet]", true, false),
        (", tables: [jsonl]", false, true),
        (BOTH, true, true),
    ] {
        let files = record(capture).files;
        assert_eq!(files.contains_key("events.parquet"), parquet, "{capture}");
        assert_eq!(files.contains_key("events.jsonl"), jsonl, "{capture}");
    }
}
