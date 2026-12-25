//! Records a run in files that stand on their own.
//!
//! [`Recorder`] watches a run and writes a dataset. `docs/datasets.md` describes the
//! files. The same scenario, seed and version give the same bytes, also in a
//! browser: this crate does not open files itself, but asks its caller for something
//! to write to.
//!
//! No file holds a key, except `keys.json`, which exists only if the scenario sets
//! `export_keys`.

mod capture;
mod keys;
mod manifest;
mod measurements;
mod pcapng;
mod sctp;
mod tables;
mod udp;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::net::Ipv4Addr;

use rusty_core_codec::{pfcp::delivery::Datagram, traffic::TunnelDatagram};
use rusty_core_node::{EventKind, NodeId, Observed, Observer, RunEvent};
use rusty_core_scenario::{Interface, Scenario};
use rusty_core_setup::{AnyNode, Event, Message, Timer};
use serde::Serialize;

use capture::{N2Capture, UdpCapture};
use keys::KeyLog;
use manifest::{Hashing, Manifest};
use measurements::{Measured, Measurements, OpenMetrics};
use tables::Tables;

const SCENARIO: &str = "scenario.yaml";
const N2: &str = "n2.pcapng";
const N3: &str = "n3.pcapng";
const N4: &str = "n4.pcapng";
const KEYS: &str = "keys.json";
const JSONL: &str = "events.jsonl";
const PARQUET: &str = "events.parquet";
const METRICS: &str = "metrics.txt";
const MANIFEST: &str = "manifest.json";

/// Where a node receives GTP-U packets (TS 29.281 §4.4.2).
const GTP_U_PORT: u16 = 2152;
/// Where a node receives PFCP requests (TS 29.244 §4.2.2). They also come from it here.
const PFCP_PORT: u16 = 8805;

/// Writes every event of a run, and what else the scenario wants to have recorded.
///
/// Let it watch the run from the start, then call [`Recorder::finish`].
///
/// It creates each file with `F`, which gets the name.
pub struct Recorder<'a, W: Write + Send, F> {
    create: F,
    names: &'a BTreeMap<NodeId, String>,
    addresses: &'a BTreeMap<NodeId, Ipv4Addr>,
    manifest: Manifest,
    files: BTreeMap<&'static str, W>,
    /// `None` only once the run has ended.
    tables: Option<Tables<Hashing<W>>>,
    measurements: Measurements,
    metrics: OpenMetrics,
    n2: Option<N2Capture<Hashing<W>>>,
    n3: Option<UdpCapture<Hashing<W>>>,
    n4: Option<UdpCapture<Hashing<W>>>,
    keys: Option<KeyLog<Hashing<W>>>,
    /// The first error. Nothing is written after it.
    result: io::Result<()>,
}

/// A complete dataset.
#[derive(Debug)]
pub struct Dataset<W> {
    /// What the files were written to, by name.
    pub files: BTreeMap<&'static str, W>,
    /// SHA-256 of the manifest, in hexadecimal. The manifest has the checksums of
    /// all other files, so two datasets with the same value are the same.
    pub checksum: String,
}

impl<'a, W: Write + Send, F: FnMut(&str) -> io::Result<W>> Recorder<'a, W, F> {
    /// Starts a dataset. `yaml` is the text that `scenario` was parsed from, and
    /// `names` says what to call the nodes. `addresses` has those on N3 and N4.
    ///
    /// # Errors
    ///
    /// If a file cannot be created or written.
    pub fn new(
        scenario: &Scenario,
        yaml: &str,
        names: &'a BTreeMap<NodeId, String>,
        addresses: &'a BTreeMap<NodeId, Ipv4Addr>,
        mut create: F,
    ) -> io::Result<Self> {
        let faults = scenario.faults.keys().map(ToString::to_string).collect();
        let jsonl = Hashing::new(create(JSONL)?);
        let tables = Tables::new(faults, jsonl, Hashing::new(create(PARQUET)?))?;
        let mut recorder = Self {
            create,
            names,
            addresses,
            manifest: Manifest::new(scenario),
            files: BTreeMap::new(),
            tables: Some(tables),
            measurements: Measurements::new(scenario),
            metrics: OpenMetrics::default(),
            n2: None,
            n3: None,
            n4: None,
            keys: None,
            result: Ok(()),
        };
        recorder.write(SCENARIO, yaml.as_bytes())?;
        if scenario.capture.export_keys {
            let file = Hashing::new((recorder.create)(KEYS)?);
            recorder.keys = Some(KeyLog::new(scenario, file)?);
        }
        for interface in &scenario.capture.interfaces {
            match interface {
                Interface::N2 => {
                    let file = Hashing::new((recorder.create)(N2)?);
                    recorder.n2 = Some(N2Capture::new(file)?);
                }
                Interface::N3 => {
                    let file = Hashing::new((recorder.create)(N3)?);
                    recorder.n3 = Some(UdpCapture::new(file, "n3", GTP_U_PORT)?);
                }
                Interface::N4 => {
                    let file = Hashing::new((recorder.create)(N4)?);
                    recorder.n4 = Some(UdpCapture::new(file, "n4", PFCP_PORT)?);
                }
                Interface::N1 => {
                    let error = "capturing N1 on the radio is not implemented";
                    return Err(io::Error::new(io::ErrorKind::Unsupported, error));
                }
            }
        }
        Ok(recorder)
    }

    /// Completes the dataset. The manifest comes last, so a dataset without a whole
    /// one is not complete.
    ///
    /// # Errors
    ///
    /// If anything could not be written, now or during the run.
    pub fn finish(mut self) -> io::Result<Dataset<W>> {
        std::mem::replace(&mut self.result, Ok(()))?;
        while let Some(values) = self.measurements.rest() {
            self.measured(&values)?;
        }
        let names = self.names;
        let metrics = std::mem::take(&mut self.metrics);
        let metrics = metrics.finish(|what| node_name(names, what.node()).into_owned())?;
        self.write(METRICS, &metrics)?;
        if let Some(tables) = self.tables.take() {
            let (jsonl, parquet) = tables.finish()?;
            self.complete(JSONL, jsonl)?;
            self.complete(PARQUET, parquet)?;
        }
        if let Some(n2) = self.n2.take() {
            self.complete(N2, n2.into_inner())?;
        }
        if let Some(n3) = self.n3.take() {
            self.complete(N3, n3.into_inner())?;
        }
        if let Some(n4) = self.n4.take() {
            self.complete(N4, n4.into_inner())?;
        }
        if let Some(keys) = self.keys.take() {
            self.complete(KEYS, keys.finish()?)?;
        }
        let mut manifest = Hashing::new((self.create)(MANIFEST)?);
        manifest.write_all(&json(&self.manifest)?)?;
        let (file, entry) = manifest.finish()?;
        self.files.insert(MANIFEST, file);
        Ok(Dataset {
            files: self.files,
            checksum: entry.into_sha256(),
        })
    }

    fn write(&mut self, name: &'static str, content: &[u8]) -> io::Result<()> {
        let mut file = Hashing::new((self.create)(name)?);
        file.write_all(content)?;
        self.complete(name, file)
    }

    fn complete(&mut self, name: &'static str, file: Hashing<W>) -> io::Result<()> {
        let (file, entry) = file.finish()?;
        self.manifest.add(name, entry);
        self.files.insert(name, file);
        Ok(())
    }
}

impl<W: Write + Send, F> Recorder<'_, W, F> {
    fn record(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> io::Result<()> {
        while let Some(values) = self.measurements.over_at(event.time.as_nanos()) {
            self.measured(&values)?;
        }
        let mut message = None;
        if let EventKind::Sent { to, message: sent } = event.kind {
            let hidden = sent.without_keys();
            self.capture(event, to, sent, &hidden)?;
            message = Some(hidden);
        }
        self.measurements.add(event, message.as_ref());
        if let Some(tables) = &mut self.tables {
            tables.add(event, message, self.names)?;
        }
        Ok(())
    }

    /// Adds the measurements of an interval.
    fn measured(&mut self, values: &[Measured]) -> io::Result<()> {
        for measured in values {
            if let Some(tables) = &mut self.tables {
                tables.add_measured(measured, self.names)?;
            }
            self.metrics.add(measured);
        }
        Ok(())
    }

    /// Adds a message to the capture of its interface. `hidden` is the same without keys.
    fn capture(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
        to: NodeId,
        message: Observed<'_, Message>,
        hidden: &Message,
    ) -> io::Result<()> {
        let nodes = [event.node, to];
        if let Some(keys) = &mut self.keys
            && let Message::Nudm(message) = message.with_keys()
        {
            keys.sent(event.id, nodes, message)?;
        }
        let when = (event.time, event.id);
        let name = |id| node_name(self.names, id).into_owned();
        match hidden {
            Message::N2(octets) => {
                if let Some(n2) = &mut self.n2 {
                    n2.sent(when, nodes, octets, name)?;
                }
            }
            Message::N3(datagram) => {
                if let Some(n3) = &mut self.n3 {
                    n3.sent(when, nodes, datagram, self.addresses, name)?;
                }
            }
            Message::N4(Datagram(octets)) => {
                if let Some(n4) = &mut self.n4 {
                    let datagram = TunnelDatagram {
                        octets: octets.clone(),
                        marking: None,
                        stands_for: None,
                    };
                    n4.sent(when, nodes, &datagram, self.addresses, name)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl<W: Write + Send, F> Observer<AnyNode> for Recorder<'_, W, F> {
    fn wants_events(&self) -> bool {
        self.result.is_ok()
    }

    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        // One input can cause several events, so the answer of `wants_events` may
        // be out of date.
        if self.result.is_ok() {
            self.result = self.record(event);
        }
    }
}

/// The name of a node, or its number if it has none.
fn node_name(names: &BTreeMap<NodeId, String>, id: NodeId) -> Cow<'_, str> {
    match names.get(&id) {
        Some(name) => name.into(),
        None => id.to_string().into(),
    }
}

/// JSON for people to read, with a line break at the end.
fn json(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut text = serde_json::to_vec_pretty(value)?;
    text.push(b'\n');
    Ok(text)
}
