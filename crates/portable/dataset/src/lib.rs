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
mod decrypt;
mod history;
mod keys;
mod manifest;
mod news;
mod openmetrics;
mod pcapng;
mod private;
mod sctp;
mod start;
mod tables;
mod udp;
mod validation;
mod version;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::net::Ipv4Addr;

use rusty_core_node::{EventKind, NodeId, Observed, Observer, RunEvent};
use rusty_core_scenario::{Configuration, Interface, Preset, Scenario, TableFormat};
use rusty_core_setup::{
    AnyNode, Event, Message, Places, Simulation, Timer, nas_ciphering, outside_name, places,
};
use rusty_core_types::Supi;
use serde::Serialize;

use capture::{N1Capture, SctpCapture, UdpCapture};
use decrypt::{Copy, Decrypter};
pub use history::History;
use history::{Secrets, on_n1};
use keys::{Authentications, KeyLog};
use manifest::{Hashing, Manifest};
pub use manifest::{Missing, Moment, Parent, ReachedLimit};
pub use news::{Known, News, with_timeline};
pub use openmetrics::CurrentMetrics;
use openmetrics::OpenMetrics;
use private::Privacy;
use sctp::Protocol;
use start::Start;
pub use tables::Needed;
pub use tables::{Apparent, Appearance, apparent_data};
pub use tables::{Content, INTERFACES, KINDS, Row, Rows};
use tables::{PhoneTable, Sent, Tables};
use validation::{Captured, Lost, Seen};
pub use version::VERSION;

const SCENARIO: &str = "scenario.yaml";
const SCENARIO_FULL: &str = "scenario-full.yaml";
const CONFIGURATION: &str = "configuration.yaml";
const N1: &str = "n1.pcapng";
const N1_DECRYPTED: &str = "n1-decrypted.pcapng";
const N2: &str = "n2.pcapng";
const N3: &str = "n3.pcapng";
const N4: &str = "n4.pcapng";
const N9: &str = "n9.pcapng";
const XN: &str = "xn.pcapng";
const XN_U: &str = "xn-u.pcapng";
const KEYS: &str = "keys.json";
const JSONL: &str = "events.jsonl";
const PARQUET: &str = "events.parquet";
const PHONES_JSONL: &str = "phones.jsonl";
const PHONES_PARQUET: &str = "phones.parquet";
const METRICS: &str = "metrics.txt";
const SNAPSHOT: &str = "snapshot.json";
const START: &str = "start.json";
const VALIDATION: &str = "validation.json";
const MANIFEST: &str = "manifest.json";

/// Where a node receives GTP-U packets (TS 29.281 §4.4.2).
const GTP_U_PORT: u16 = 2152;
/// Where a node receives PFCP requests (TS 29.244 §4.2.2). They also come from it here.
const PFCP_PORT: u16 = 8805;

/// Writes every event of a run, and what else the scenario wants to have recorded.
///
/// Let it watch the run from the start, then call [`Recorder::finish`]. If somebody changes the run
/// in between, call [`Recorder::learn`] before it goes on.
///
/// It creates each file with `F`, which gets the name.
pub struct Recorder<W: Write + Send, F> {
    create: F,
    names: BTreeMap<NodeId, String>,
    addresses: BTreeMap<NodeId, Ipv4Addr>,
    manifest: Manifest,
    files: BTreeMap<&'static str, W>,
    /// `None` only once the run has ended.
    tables: Option<Tables<Hashing<W>>>,
    /// With their names. A core for radios outside has none.
    phones: Vec<(&'static str, PhoneTable<Hashing<W>>)>,
    metrics: OpenMetrics,
    /// Those with a capture.
    interfaces: Vec<Interface>,
    n1: Option<N1Capture<Hashing<W>>>,
    decrypted: Option<(Decrypter, N1Capture<Hashing<W>>)>,
    n2: Option<SctpCapture<Hashing<W>>>,
    n3: Option<UdpCapture<Hashing<W>>>,
    n4: Option<UdpCapture<Hashing<W>>>,
    n9: Option<UdpCapture<Hashing<W>>>,
    xn: Option<SctpCapture<Hashing<W>>>,
    xn_u: Option<UdpCapture<Hashing<W>>>,
    /// Only if something needs the keys.
    authentications: Option<Authentications>,
    keys: Option<KeyLog<Hashing<W>>>,
    privacy: Privacy,
    /// What the run did, to judge at the end whether the dataset is valid.
    seen: Seen,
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
    /// Why the dataset is not valid, as `validation.json` says. Empty if it is.
    pub problems: Vec<String>,
    /// The same for somebody who may not know what the scenario does, such as its faults.
    pub apparent_problems: Vec<String>,
}

impl<W: Write + Send, F: FnMut(&str) -> io::Result<W>> Recorder<W, F> {
    /// Starts a dataset. `yaml` is the text that `scenario` was parsed from, and
    /// `names` says what to call the nodes. `addresses` has those on N3, N4 and N9
    /// of nodes that are not outside.
    ///
    /// # Errors
    ///
    /// If a file cannot be created or written.
    pub fn new(
        scenario: &Scenario,
        yaml: &str,
        names: BTreeMap<NodeId, String>,
        addresses: BTreeMap<NodeId, Ipv4Addr>,
        create: F,
    ) -> io::Result<Self> {
        let steps = scenario.named_steps();
        let rows = Rows::new(steps, places(scenario));
        let manifest = Manifest::new(scenario);
        let tables = &scenario.capture.tables;
        let mut recorder = Self::start(rows, tables, manifest, names, addresses, create)?;
        recorder.seen = Seen::new(scenario);
        recorder.write(SCENARIO, yaml.as_bytes())?;
        if let Some(full) = Preset::write_out(yaml) {
            recorder.write(SCENARIO_FULL, full.as_bytes())?;
        }
        for format in tables {
            let name = match format {
                TableFormat::Jsonl => PHONES_JSONL,
                TableFormat::Parquet => PHONES_PARQUET,
            };
            let file = Hashing::new((recorder.create)(name)?);
            let mut table = PhoneTable::new(*format, file)?;
            table.add(scenario.members())?;
            recorder.phones.push((name, table));
        }
        if scenario.capture.export_keys {
            let file = Hashing::new((recorder.create)(KEYS)?);
            recorder.keys = Some(KeyLog::new(scenario, file)?);
        }
        if scenario.capture.decrypted_n1 {
            let file = Hashing::new((recorder.create)(N1_DECRYPTED)?);
            let decrypter = Decrypter::new(nas_ciphering(scenario));
            recorder.decrypted = Some((decrypter, N1Capture::decrypted(file)?));
        }
        if recorder.keys.is_some() || recorder.decrypted.is_some() {
            recorder.authentications = Some(Authentications::new(scenario));
        }
        recorder.capture_all(&scenario.capture.interfaces)?;
        Ok(recorder)
    }

    /// Starts a dataset in the middle of a run. It has everything that happens from now on, and a
    /// list of what there is.
    ///
    /// `history` has followed the run from its start, and `simulation` is the run as it is now.
    /// `scenario` and `yaml` are those that the run started with. If nothing has happened yet, this
    /// is the same as [`Recorder::new`].
    ///
    /// # Errors
    ///
    /// If a file cannot be created or written.
    pub fn join(
        history: &History,
        simulation: &Simulation,
        scenario: &Scenario,
        yaml: &str,
        create: F,
    ) -> io::Result<Self> {
        let (names, addresses) = (simulation.names.clone(), simulation.addresses.clone());
        let mut recorder = Self::new(scenario, yaml, names, addresses, create)?;
        if !history.has_begun {
            return Ok(recorder);
        }
        let moment = Moment::of(simulation);
        recorder.manifest.started = Some(moment);
        let start = Start::new(scenario, simulation, moment);
        recorder.write(START, &json(&start)?)?;
        recorder.seen = history.seen.clone();
        recorder.seen.start(simulation);
        if let Some(tables) = &mut recorder.tables {
            tables.go_on_from(history.rows.clone());
        }
        let Some(Secrets {
            authentications,
            decrypter,
        }) = history.secrets.clone()
        else {
            return Ok(recorder);
        };
        if let Some(keys) = &mut recorder.keys {
            let names = &simulation.names;
            let added = simulation.added.iter();
            let added = added.filter_map(|id| Some((*id, names.get(id)?.as_str())));
            keys.learn(added);
            for authentication in decrypter.authentications() {
                keys.add(authentication)?;
            }
        }
        recorder.authentications = Some(authentications);
        if let Some((from_start, _)) = &mut recorder.decrypted {
            *from_start = decrypter;
        }
        Ok(recorder)
    }

    /// Starts a dataset of a core for radios outside, like [`Recorder::new`]. `yaml` is the text
    /// that `configuration` was parsed from.
    ///
    /// It has no way to get the keys of the subscribers, so it cannot record them. `subscribers`
    /// are all that the core knows, so that it can replace their identities.
    ///
    /// # Errors
    ///
    /// If a file cannot be created or written.
    pub fn live(
        configuration: &Configuration,
        yaml: &str,
        subscribers: impl IntoIterator<Item = Supi>,
        names: BTreeMap<NodeId, String>,
        addresses: BTreeMap<NodeId, Ipv4Addr>,
        create: F,
    ) -> io::Result<Self> {
        let capture = &configuration.capture;
        let manifest = Manifest::live(capture);
        let rows = Rows::new(Vec::new(), Places::default());
        let tables = &capture.tables;
        let mut recorder = Self::start(rows, tables, manifest, names, addresses, create)?;
        recorder.privacy = Privacy::new(capture, configuration.plmn, subscribers);
        recorder.write(CONFIGURATION, yaml.as_bytes())?;
        recorder.capture_all(&capture.interfaces)?;
        Ok(recorder)
    }

    /// With the files that every dataset has. `formats` has those of the event table.
    fn start(
        rows: Rows,
        formats: &[TableFormat],
        manifest: Manifest,
        names: BTreeMap<NodeId, String>,
        addresses: BTreeMap<NodeId, Ipv4Addr>,
        mut create: F,
    ) -> io::Result<Self> {
        let mut table = |format, name| {
            let wanted = formats.contains(&format);
            wanted.then(|| create(name).map(Hashing::new)).transpose()
        };
        let jsonl = table(TableFormat::Jsonl, JSONL)?;
        let parquet = table(TableFormat::Parquet, PARQUET)?;
        let tables = Tables::new(rows, jsonl, parquet)?;
        Ok(Self {
            create,
            names: with_timeline(names),
            addresses,
            manifest,
            files: BTreeMap::new(),
            tables: Some(tables),
            phones: Vec::new(),
            metrics: OpenMetrics::default(),
            interfaces: Vec::new(),
            n1: None,
            decrypted: None,
            n2: None,
            n3: None,
            n4: None,
            n9: None,
            xn: None,
            xn_u: None,
            authentications: None,
            keys: None,
            privacy: Privacy::default(),
            seen: Seen::default(),
            result: Ok(()),
        })
    }

    fn capture_all(&mut self, interfaces: &[Interface]) -> io::Result<()> {
        self.interfaces = interfaces.to_vec();
        for interface in interfaces {
            match interface {
                Interface::N2 => {
                    let file = Hashing::new((self.create)(N2)?);
                    self.n2 = Some(SctpCapture::new(file, "n2", Protocol::NGAP)?);
                }
                Interface::N3 => {
                    let file = Hashing::new((self.create)(N3)?);
                    self.n3 = Some(UdpCapture::new(file, "n3", GTP_U_PORT)?);
                }
                Interface::N4 => {
                    let file = Hashing::new((self.create)(N4)?);
                    self.n4 = Some(UdpCapture::new(file, "n4", PFCP_PORT)?);
                }
                Interface::N9 => {
                    let file = Hashing::new((self.create)(N9)?);
                    self.n9 = Some(UdpCapture::new(file, "n9", GTP_U_PORT)?);
                }
                Interface::Xn => {
                    let file = Hashing::new((self.create)(XN)?);
                    self.xn = Some(SctpCapture::new(file, "xn", Protocol::XNAP)?);
                    let file = Hashing::new((self.create)(XN_U)?);
                    self.xn_u = Some(UdpCapture::new(file, "xn-u", GTP_U_PORT)?);
                }
                Interface::N1 => {
                    let file = Hashing::new((self.create)(N1)?);
                    self.n1 = Some(N1Capture::new(file)?);
                }
            }
        }
        Ok(())
    }

    /// What went wrong, if anything did. Nothing is recorded after that.
    pub fn problem(&self) -> Option<&io::Error> {
        self.result.as_ref().err()
    }

    /// How many octets [`Recorder::finish`] will write of what grows with the run: the
    /// measurements, because their format wants all of a kind together, and the end of the event
    /// table in Parquet. Rows of that table that wait are not counted.
    pub fn waiting(&self) -> u64 {
        self.metrics.octets() + self.tables.as_ref().map_or(0, Tables::waiting)
    }

    /// Says that events are missing here, which came after the last one that was recorded. The
    /// dataset then says so too. Those with measurements must not be among them, because totals
    /// would be wrong.
    pub fn missed(&mut self, missing: Missing) {
        self.manifest.missing.push(missing);
        if let Some(tables) = &mut self.tables {
            tables.missed();
        }
    }

    /// Says that the run is a fork of another one. The dataset then names it.
    pub fn forked_from(&mut self, parent: Parent) {
        self.manifest.parent = Some(parent);
    }

    /// Says that the run does not go on until the end of its scenario. The dataset then says so,
    /// because a whole run of the scenario gives another one.
    pub fn stopped_at(&mut self, moment: Moment) {
        self.manifest.stopped = Some(moment);
    }

    /// Says that the recording ends although the run can go on. The dataset then says so.
    pub fn ended_at(&mut self, moment: Moment) {
        self.manifest.ended = Some(moment);
    }

    /// Says that the recording ends because of this limit, whether the run goes on or not.
    pub const fn reached(&mut self, limit: ReachedLimit) {
        self.manifest.reached_limit = Some(limit);
    }

    /// Whether it did not start with the run.
    pub const fn has_joined(&self) -> bool {
        self.manifest.started.is_some()
    }

    /// Says that something was added to the run so many times. `snapshot` is the content of a file
    /// that has all of it, and where the run is now. The dataset gets it, because the scenario alone
    /// gives another run. The table of phones gets those that are in the `grown` scenario, and not in the
    /// one from `before`.
    ///
    /// # Errors
    ///
    /// If the file cannot be written.
    pub fn changed(
        &mut self,
        times: usize,
        snapshot: &str,
        before: &Scenario,
        grown: &Scenario,
    ) -> io::Result<()> {
        self.manifest.changes = times;
        for (_, table) in &mut self.phones {
            table.add(grown.members_since(before))?;
        }
        self.write(SNAPSHOT, snapshot.as_bytes())
    }

    /// Completes the dataset. `end` is the simulation that was recorded, as it is now. A core
    /// for radios outside has none, so much less is checked. The manifest comes last, so a
    /// dataset without a whole one is not complete.
    ///
    /// # Errors
    ///
    /// If anything could not be written, now or during the run.
    pub fn finish(mut self, end: Option<&Simulation>) -> io::Result<Dataset<W>> {
        std::mem::replace(&mut self.result, Ok(()))?;
        let lost = Lost {
            stopped: self.manifest.stopped,
            reached_limit: self.manifest.reached_limit,
            has_ended: self.manifest.ended.is_some(),
            missing: self.manifest.missing.iter().map(Missing::events).sum(),
        };
        let phones: Vec<_> = self
            .phones
            .iter()
            .map(|(name, it)| (*name, it.rows()))
            .collect();
        let report = self.seen.judge(&self.captured(), &phones, lost, end);
        for (name, table) in std::mem::take(&mut self.phones) {
            self.complete(name, table.finish()?)?;
        }
        let mut metrics = Hashing::new((self.create)(METRICS)?);
        let name = |node| node_name(&self.names, node).into_owned();
        self.metrics.finish(&mut metrics, name)?;
        self.complete(METRICS, metrics)?;
        if let Some(tables) = self.tables.take() {
            let (jsonl, parquet) = tables.finish()?;
            for (name, table) in [(JSONL, jsonl), (PARQUET, parquet)] {
                if let Some(table) = table {
                    self.complete(name, table)?;
                }
            }
        }
        if let Some(n1) = self.n1.take() {
            self.complete(N1, n1.into_inner())?;
        }
        if let Some((_, copy)) = self.decrypted.take() {
            self.complete(N1_DECRYPTED, copy.into_inner())?;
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
        if let Some(n9) = self.n9.take() {
            self.complete(N9, n9.into_inner())?;
        }
        if let Some(xn) = self.xn.take() {
            self.complete(XN, xn.into_inner())?;
        }
        if let Some(xn_u) = self.xn_u.take() {
            self.complete(XN_U, xn_u.into_inner())?;
        }
        if let Some(keys) = self.keys.take() {
            self.complete(KEYS, keys.finish()?)?;
        }
        self.write(VALIDATION, &json(&report)?)?;
        let mut manifest = Hashing::new((self.create)(MANIFEST)?);
        manifest.write_all(&json(&self.manifest)?)?;
        let (file, entry) = manifest.finish()?;
        self.files.insert(MANIFEST, file);
        Ok(Dataset {
            files: self.files,
            checksum: entry.into_sha256(),
            problems: report.problems(),
            apparent_problems: report.apparent_problems(),
        })
    }

    /// How many messages each capture has.
    fn captured(&self) -> Vec<Captured> {
        let on = |interface: &Interface| {
            let sctp =
                |capture: &Option<SctpCapture<_>>| capture.as_ref().map(SctpCapture::messages);
            let udp = |capture: &Option<UdpCapture<_>>| capture.as_ref().map(UdpCapture::messages);
            let (file, interface, messages) = match interface {
                Interface::N1 => (N1, "n1", self.n1.as_ref().map(N1Capture::messages)),
                Interface::N2 => (N2, "n2", sctp(&self.n2)),
                Interface::N3 => (N3, "n3", udp(&self.n3)),
                Interface::N4 => (N4, "n4", udp(&self.n4)),
                Interface::N9 => (N9, "n9", udp(&self.n9)),
                // Both files are on the same interface.
                Interface::Xn => {
                    let both = sctp(&self.xn).zip(udp(&self.xn_u));
                    let both = both.map(|(xn, xn_u)| xn + xn_u);
                    ("xn.pcapng and xn-u.pcapng", "xn", both)
                }
            };
            Captured {
                file,
                interface,
                messages: messages.unwrap_or_default(),
            }
        };
        let decrypted = self.decrypted.as_ref().map(|(_, it)| Captured {
            file: N1_DECRYPTED,
            interface: "n1",
            messages: it.messages(),
        });
        self.interfaces.iter().map(on).chain(decrypted).collect()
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

impl<W: Write + Send, F> Recorder<W, F> {
    /// Learns what was added to the run, before anything of it is in an event.
    pub fn learn(&mut self, news: News) {
        let News { steps, names } = news;
        self.seen.learn(&steps);
        if let Some(tables) = &mut self.tables {
            tables.add_steps(steps);
        }
        if let Some(keys) = &mut self.keys {
            keys.learn(names.iter().map(|(id, name)| (*id, name.as_str())));
        }
        self.names.extend(names);
    }

    fn record(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> io::Result<()> {
        let mut message = None;
        if let EventKind::Sent { to, message: sent } = event.kind {
            let hidden = Sent::hidden(sent, &mut self.privacy);
            self.capture(event, to, sent, &hidden)?;
            message = Some(hidden);
        }
        if let EventKind::Reported(Event::Measured(measured)) = event.kind {
            let node = event.node;
            let name = node_name(&self.names, node);
            self.metrics
                .add(event.time.as_nanos(), node, &name, measured)?;
        }
        self.seen.event(event);
        if let Some(tables) = &mut self.tables {
            let names = self.privacy.names.as_mut();
            let interface = tables.add(event, message.as_mut(), &self.names, names)?;
            // What tells of a lost association is no real message, so no capture has it.
            if let EventKind::Sent { message, .. } = event.kind
                && !matches!(message.with_keys(), Message::N2Lost)
            {
                self.seen.sent(interface);
            }
        }
        Ok(())
    }

    /// Adds a message to the capture of its interface. `hidden` is the same without what must
    /// not be recorded.
    fn capture(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
        to: NodeId,
        message: Observed<'_, Message>,
        hidden: &Sent,
    ) -> io::Result<()> {
        let nodes = [event.node, to];
        if let Some(authentications) = &mut self.authentications
            && let Message::Nudm(message) = message.with_keys()
            && let Some(authentication) = authentications.sent(event.id, nodes, message)
        {
            if let Some(keys) = &mut self.keys {
                keys.add(&authentication)?;
            }
            if let Some((decrypter, _)) = &mut self.decrypted {
                decrypter.authentication(&authentication);
            }
        }
        let when = (event.time, event.id);
        let name = |id| node_name(&self.names, id).into_owned();
        if let Some((phone, direction, nas)) = on_n1(nodes, &hidden.message) {
            if let Some(n1) = &mut self.n1 {
                n1.sent(when, nodes, nas, None, name)?;
            }
            if let Some((decrypter, copy)) = &mut self.decrypted {
                let opened = decrypter.open(phone, direction, nas);
                let comment = opened.comment();
                let octets = match &opened {
                    Copy::Opened { octets, .. } => octets,
                    Copy::Same | Copy::Unreadable => nas,
                };
                copy.sent(when, nodes, octets, comment.as_deref(), name)?;
            }
        }
        match &hidden.message {
            Message::N2(octets) => {
                if let Some(n2) = &mut self.n2 {
                    n2.sent(when, nodes, (octets, hidden.stream()), name)?;
                }
            }
            Message::Xn(octets) => {
                if let Some(xn) = &mut self.xn {
                    xn.sent(when, nodes, (octets, hidden.stream()), name)?;
                }
            }
            Message::XnU(datagram) => {
                if let Some(xn_u) = &mut self.xn_u {
                    xn_u.sent(when, nodes, datagram.into(), &self.addresses, name)?;
                }
            }
            Message::N3(datagram) => {
                if let Some(n3) = &mut self.n3 {
                    n3.sent(when, nodes, datagram.into(), &self.addresses, name)?;
                }
            }
            Message::N4(datagram) => {
                if let Some(n4) = &mut self.n4 {
                    n4.sent(when, nodes, datagram.into(), &self.addresses, name)?;
                }
            }
            Message::N9(datagram) => {
                if let Some(n9) = &mut self.n9 {
                    n9.sent(when, nodes, datagram.into(), &self.addresses, name)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl<W: Write + Send, F> Observer<AnyNode> for Recorder<W, F> {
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

/// The name of a node. One outside gets one that says how it is connected.
fn node_name(names: &BTreeMap<NodeId, String>, id: NodeId) -> Cow<'_, str> {
    match names.get(&id) {
        Some(name) => name.into(),
        None => outside_name(id).unwrap_or_else(|| id.to_string()).into(),
    }
}

/// JSON for people to read, with a line break at the end.
fn json(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut text = serde_json::to_vec_pretty(value)?;
    text.push(b'\n');
    Ok(text)
}

#[cfg(test)]
mod tests {
    use rusty_core_node::Time;

    use super::*;

    const CHAINED: &str = include_str!("../../../../scenarios/chained-upfs.yaml");

    type Capture = (&'static str, fn(&mut InMemory));
    type InMemory = Recorder<Vec<u8>, fn(&str) -> io::Result<Vec<u8>>>;

    /// A recorder of a whole run that captures all interfaces, before it finishes.
    fn recorded(scenario: &Scenario, yaml: &str) -> InMemory {
        let mut simulation = Simulation::new(scenario).unwrap();
        let (names, addresses) = (simulation.names.clone(), simulation.addresses.clone());
        let create: fn(&str) -> _ = |_| Ok(Vec::new());
        let mut recorder = Recorder::new(scenario, yaml, names, addresses, create).unwrap();
        let end = Time::ZERO.after(scenario.stop.at);
        simulation.sim.run_until(end, &mut recorder);
        recorder
    }

    /// Each capture is compared with the event table.
    #[test]
    fn notices_a_capture_without_its_messages() {
        let yaml = CHAINED.replace("[n3, n4, n9]", "[n1, n2, n3, n4, n9, xn]");
        assert_ne!(yaml, CHAINED);
        let scenario = Scenario::parse(&yaml).unwrap();
        let captures: [Capture; 5] = [
            (N1, |it| it.n1 = None),
            (N2, |it| it.n2 = None),
            (N3, |it| it.n3 = None),
            (N4, |it| it.n4 = None),
            (N9, |it| it.n9 = None),
        ];
        for (file, lose) in captures {
            let mut recorder = recorded(&scenario, &yaml);
            assert_eq!(recorder.captured().len(), 6);
            lose(&mut recorder);
            let problems = recorder.finish(None).unwrap().problems;
            let start = format!("recording: {file} has 0 messages");
            assert!(
                matches!(&problems[..], [problem] if problem.starts_with(&start)),
                "{file}: {problems:?}"
            );
        }
        let whole = recorded(&scenario, &yaml).finish(None).unwrap();
        assert!(whole.problems.is_empty(), "{:?}", whole.problems);
    }
}
