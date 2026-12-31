//! Runs the core on the clock, with real sockets for the radios outside.
//!
//! One thread runs all functions (ADR 15). Others only read the sockets and write the recording.

use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusty_core_codec::traffic::{IpPacket, TunnelDatagram};
use rusty_core_dataset::{CurrentMetrics, Recorder};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::{Access, Configuration, KeyFile, LiveCapture, SctpChoice};
use rusty_core_sctp::Config;
use rusty_core_setup::{
    AMF, AnyNode, Between, Event, INTERNET, LiveCore, Message, Timer, UPF, outside_address,
};
use rusty_core_sim::{Outbound, Sim};
use rusty_core_smf as smf;
use rusty_core_transport::{Choice, Settings, Transport};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use signal_hook::consts::{SIGINT, SIGTERM};

use crate::failure::Failure;
use crate::record::{self, Options, Queue, Readers, Recording};
use crate::{explain, read_input, warn, warn_if_others_can_read};
use randomness::System;

mod brevity;
mod complaints;
mod inbox;
mod metrics;
mod n2;
mod n3;
mod n6;
#[cfg(test)]
#[path = "../../../../pure/sctp/tests/common/mod.rs"]
mod network;
mod randomness;

use brevity::Brief;
use complaints::Complaints;
use inbox::Inbox;
use metrics::Page;
use n2::{Connections, News};
use n3::Tunnels;
use n6::{Gateway, Refusal};

/// The longest pause, after which the program looks whether it has to end.
const PAUSE: Duration = Duration::from_millis(100);
/// The pause while a gNB has no room for a message.
const SHORT_PAUSE: Duration = Duration::from_millis(5);

/// Runs a core until a signal ends it, and records it if there is a directory.
pub(crate) fn run(
    configuration: &Path,
    keys: &Path,
    directory: Option<&Path>,
) -> Result<(), Failure> {
    let wrong = |file, found: Vec<_>| Failure::wrong(explain(file, &found));
    let yaml = read_input(configuration)?;
    let parsed = Configuration::parse(&yaml).map_err(|found| wrong(configuration, found))?;
    let secrets = read_input(keys)?;
    let secrets = KeyFile::parse(&secrets, &parsed).map_err(|found| wrong(keys, found))?;
    warn_if_others_can_read(keys, "keys");
    warn_about_others(&parsed, configuration);
    if let Some(directory) = directory {
        warn(format_args!(
            "{} will show {}. If phones belong to real people, this is personal data, see \
             docs/run.md",
            directory.display(),
            personal_data(&parsed.capture)
        ));
    }

    let ends = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM] {
        // The first signal lets the core end in order, and the second one ends it at once.
        signal_hook::flag::register_conditional_shutdown(signal, 1, Arc::clone(&ends))
            .and_then(|_| signal_hook::flag::register(signal, Arc::clone(&ends)))
            .map_err(|error| format!("cannot react to signals: {error}"))?;
    }

    let started_at = SystemTime::now().duration_since(UNIX_EPOCH);
    let started_at = started_at.map_or(0, |time| time.as_secs());
    let mut core = LiveCore::new(&parsed, &secrets, System::default(), started_at)
        .map_err(|error| Failure::wrong(format!("{}: {error}", keys.display())))?;
    let subscribers: Vec<_> = secrets.subscribers.keys().copied().collect();
    drop(secrets);
    let transport = open_n2(&parsed)?;
    let tunnels = open_n3(parsed.n3_address)?;
    let gateway = open_n6(&parsed)?;
    let page = parsed.metrics.map(|address| {
        Page::open(address)
            .map_err(|error| format!("cannot wait for Prometheus at {address}: {error}"))
    });
    let page = page.transpose()?;

    let (names, addresses) = (core.names.clone(), core.addresses.clone());
    let start = |directory| {
        let subscribers = subscribers.iter().copied();
        let new = |create| {
            Recorder::live(
                &parsed,
                &yaml,
                subscribers,
                names.clone(),
                addresses.clone(),
                create,
            )
        };
        let options = Options {
            readers: Readers::OnlyUser,
            limit: Some(parsed.capture.size_limit),
            beside: (record::processors() > 1).then_some(Queue::live(parsed.capture.allow_gaps)),
            joined: None,
            is_made: false,
        };
        let recording = Recording::start(directory, &options, new);
        let recording = recording
            .map_err(|error| Failure::of(error.kind(), cannot_record(directory, &error)))?;
        Ok::<_, Failure>((directory, recording))
    };
    let mut observers = Observers {
        printer: Brief::new(&names, io::BufWriter::new(io::stdout().lock())),
        recording: directory.map(start).transpose()?,
        gateway: gateway.as_ref(),
        page: page.as_ref().map(|page| (page, CurrentMetrics::default())),
        names: &names,
        size_limit: parsed.capture.size_limit,
        has_warned_of_gap: false,
        has_warned: false,
        failure: None,
    };
    if let Some(address) = parsed.metrics {
        let text = format!("Prometheus can ask at http://{address}/metrics");
        observers.printer.note("metrics", &text, core.sim.now());
    }
    let allowed = parsed.gnbs.as_ref();
    let allowed = allowed.map(|gnbs| gnbs.values().flatten().copied().collect());
    let result = serve(
        &mut core.sim,
        &transport,
        tunnels,
        gateway.as_ref(),
        allowed,
        &ends,
        &mut observers,
    );
    // What happened before an error is worth keeping too.
    Ok(result.and(observers.finish())?)
}

fn cannot_record(directory: &Path, error: &io::Error) -> String {
    format!("cannot record in {}: {error}", directory.display())
}

/// Everything that watches the core.
struct Observers<'a, W> {
    printer: Brief<'a, W>,
    /// With its directory.
    recording: Option<(&'a Path, Recording)>,
    /// Has to know which phone has which address.
    gateway: Option<&'a Gateway>,
    /// What Prometheus gets, and what it is made from.
    page: Option<(&'a Page, CurrentMetrics)>,
    names: &'a BTreeMap<NodeId, String>,
    /// How many octets the files of the recording may have.
    size_limit: u64,
    /// Whether the user knows that events are missing.
    has_warned_of_gap: bool,
    /// Whether the user knows that recording has failed.
    has_warned: bool,
    /// Why the recording could not be completed when it was full.
    failure: Option<String>,
}

impl<W: Write> Observer<AnyNode> for Observers<'_, W> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.printer.event(event);
        if let Some(gateway) = self.gateway
            && let EventKind::Reported(Event::Smf(smf::Event::DataSessionOpened {
                supi,
                session,
                address,
                ..
            })) = event.kind
        {
            gateway.opened(*supi, *session, *address);
        }
        if let Some((_, metrics)) = &mut self.page {
            metrics.event(event);
        }
        if let Some((_, recording)) = &mut self.recording {
            recording.observer().event(event);
        }
    }
}

impl<W: Write> Observers<'_, W> {
    /// Shows what was printed and measured. The core goes on if it cannot be recorded any more, because its
    /// radios matter more, but says so.
    fn flush(&mut self, now: Time) -> Result<(), String> {
        self.printer.pass(now);
        if let Some((page, metrics)) = &mut self.page
            && let Some(text) = metrics.take_changed(self.names)
        {
            page.show(text);
        }
        if let Some((directory, recording)) = &mut self.recording {
            let directory = directory.display();
            recording.flush();
            if !self.has_warned
                && let Some(problem) = recording.problem()
            {
                self.has_warned = true;
                warn(format_args!(
                    "nothing more is recorded in {directory}: {problem}"
                ));
            }
            if !self.has_warned_of_gap && recording.has_gaps() {
                self.has_warned_of_gap = true;
                warn(format_args!(
                    "events are left out of {directory}, because this machine cannot record them \
                     as fast as they come. The core goes on. If the recording does not end before \
                     them, `missing` in its manifest says which"
                ));
            }
        }
        self.end_full_recording(", but the core goes on.");
        self.printer.flush().map_err(crate::cannot_write_output)
    }

    /// Says so if the recording was as large as it may get, and so is complete. `then` ends the
    /// sentence.
    fn end_full_recording(&mut self, then: &str) {
        let Some((place, recording)) = &mut self.recording else {
            return;
        };
        let Some(result) = recording.take_full() else {
            return;
        };
        let directory = place.display();
        let limit = self.size_limit >> 20;
        match result {
            Ok(completed) => warn(format_args!(
                "the recording in {directory}, sha256:{}, has reached {limit} MiB and ends \
                 here{then} For a longer one, raise size_limit_mib",
                completed.checksum
            )),
            Err(error) => {
                warn(format_args!(
                    "nothing more is recorded in {directory}: {error}"
                ));
                self.failure = Some(cannot_record(place, &error));
            }
        }
        self.recording = None;
    }

    /// Completes the recording, unless that has happened already.
    fn finish(mut self) -> Result<(), String> {
        if let Some((_, recording)) = &mut self.recording {
            recording.catch_up();
        }
        self.end_full_recording(".");
        let printed = self.printer.finish().map_err(crate::cannot_write_output);
        if let Some(failure) = self.failure {
            return Err(failure);
        }
        let Some((directory, recording)) = self.recording else {
            return printed;
        };
        let completed = recording.finish(None);
        let completed = completed.map_err(|error| cannot_record(directory, &error))?;
        printed.and(crate::print_recorded(directory, &completed))
    }
}

/// Carries messages between the core and the sockets until it has to end.
fn serve(
    sim: &mut Sim<AnyNode, Between, System>,
    transport: &Transport,
    mut tunnels: Tunnels,
    gateway: Option<&Gateway>,
    allowed: Option<BTreeSet<IpAddr>>,
    ends: &AtomicBool,
    observers: &mut Observers<'_, impl Write>,
) -> Result<(), String> {
    let inbox = Inbox::default();
    thread::scope(|scope| {
        let cannot_start = |error| format!("cannot start a thread: {error}");
        let new = |name: &str| thread::Builder::new().name(name.to_owned());
        // Whatever happens, the threads have to hear that it is over.
        let _guard = EndsInbox(&inbox);
        let socket = tunnels.socket().map_err(cannot_start)?;
        new("n2")
            .spawn_scoped(scope, || read_n2(transport, &inbox))
            .map_err(cannot_start)?;
        let inbox = &inbox;
        let on_n3 = allowed.clone();
        new("n3")
            .spawn_scoped(scope, move || n3::read(&socket, on_n3.as_ref(), inbox))
            .map_err(cannot_start)?;

        let started = Instant::now();
        if let Some(gateway) = gateway {
            new("n6")
                .spawn_scoped(scope, move || gateway.read(inbox, || started.elapsed()))
                .map_err(cannot_start)?;
        }

        if let Some((page, _)) = &observers.page {
            let page = *page;
            new("metrics")
                .spawn_scoped(scope, move || page.serve(inbox))
                .map_err(cannot_start)?;
        }

        let mut complaints = Complaints::default();
        let mut connections = Connections::new(transport, allowed);
        while !ends.load(Ordering::Relaxed) {
            let now = Time::ZERO.after(started.elapsed());
            let due = sim.next_time().map_or(PAUSE, |next| next.since(now));
            let most = if connections.is_waiting() {
                SHORT_PAUSE
            } else {
                PAUSE
            };
            let mut content = inbox.take(due.min(most));

            // First what was due before all this arrived.
            sim.run_until(Time::ZERO.after(started.elapsed()), observers);
            complaints.lost += content.lost;
            complaints.lost_on_n6 += content.lost_on_n6;
            complaints.on_n3.take(&mut content.strangers);
            complaints.on_n2.take(&mut connections.strangers);
            complaints.unproven.take(&mut connections.unproven);
            for (interface, text) in complaints.report(started.elapsed()) {
                observers.printer.note(interface, &text, sim.now());
            }
            for text in content.notes_on_n6 {
                observers.printer.note("n6", &text, sim.now());
            }
            for report in content.n2 {
                tell(sim, connections.take(report), observers);
            }
            for (from, octets) in content.n3 {
                tunnels.received(from, &octets);
                let peer = LiveCore::<System>::n3_peer(*from.ip());
                let message = Message::N3(TunnelDatagram::new(octets));
                sim.send(peer, UPF, message, observers);
            }
            for octets in content.n6 {
                let packet = IpPacket {
                    octets,
                    stands_for: None,
                    departure: None,
                };
                sim.send(INTERNET, UPF, Message::N6(packet), observers);
            }
            sim.run_until(sim.now(), observers);

            for Outbound { to, message, .. } in sim.take_outbound() {
                match message {
                    Message::N2(octets) => {
                        if let Some(number) = LiveCore::<System>::n2_connection(to) {
                            connections.add(number, octets);
                        }
                    }
                    Message::N3(datagram) => {
                        if let Some(address) = outside_address(to) {
                            tunnels.send(address, &datagram);
                        }
                    }
                    Message::N6(packet) => {
                        let now = started.elapsed();
                        match gateway.map(|gateway| gateway.send(&packet.octets, now)) {
                            Some(Err(Refusal::Closed(to))) => complaints.closed.add(to.into()),
                            Some(Err(Refusal::Tunnel(to))) => complaints.tunnels.add(to.into()),
                            Some(Err(Refusal::Unsupported)) => complaints.unsupported += 1,
                            Some(Ok(())) | None => {}
                        }
                    }
                    // Nothing else is for anybody outside.
                    _ => {}
                }
            }
            tunnels.answered();
            let news = connections.send();
            tell(sim, news, observers);
            observers.flush(sim.now())?;
        }
        Ok(())
    })
}

/// Tells the core and the user what happened on N2.
fn tell(
    sim: &mut Sim<AnyNode, Between, System>,
    news: Vec<News>,
    observers: &mut Observers<'_, impl Write>,
) {
    for news in news {
        let (number, message) = match news {
            News::Message(number, octets) => (number, Message::N2(octets)),
            News::Lost(number) => (number, Message::N2Lost),
            News::Note(text) => {
                observers.printer.note("n2", &text, sim.now());
                continue;
            }
        };
        let peer = LiveCore::<System>::n2_peer(number);
        sim.send(peer, AMF, message, observers);
    }
}

/// Ends the threads when it is dropped.
struct EndsInbox<'a>(&'a Inbox);

impl Drop for EndsInbox<'_> {
    fn drop(&mut self) {
        self.0.end();
    }
}

fn read_n2(transport: &Transport, inbox: &Inbox) {
    while inbox.is_open() {
        if let Some(report) = transport.next(Some(PAUSE)) {
            inbox.add_n2(report);
        }
    }
}

fn open_n2(configuration: &Configuration) -> Result<Transport, String> {
    let settings = Settings {
        choice: match configuration.n2.sctp {
            SctpChoice::Auto => Choice::Auto,
            SctpChoice::UserSpace => Choice::UserSpace,
            SctpChoice::Kernel => Choice::Kernel,
        },
        addresses: configuration.n2.addresses.clone(),
        port: n2::PORT,
        config: sctp_config(),
    };
    Transport::open(settings).map_err(|error| format!("cannot listen for gNBs: {error}"))
}

/// Starts to receive packets of phones.
fn open_n3(address: Ipv4Addr) -> Result<Tunnels, String> {
    let tunnels = Tunnels::open(address).map_err(|error| {
        format!(
            "cannot receive packets of phones at {address}:{}: {error}",
            n3::PORT
        )
    })?;
    if let Some(room) = tunnels.little_room() {
        warn(format_args!(
            "phones may be slow, because Linux gives their packets only {} KiB to wait in. \
             To solve it, raise net.core.rmem_max as docs/performance.md says",
            room / 1024
        ));
    }
    Ok(tunnels)
}

/// The way to real networks, if phones may go there.
fn open_n6(configuration: &Configuration) -> Result<Option<Gateway>, String> {
    let gnbs = configuration.gnbs.iter().flat_map(BTreeMap::values);
    let gnbs = gnbs.flatten().filter_map(|gnb| match gnb.to_canonical() {
        IpAddr::V4(address) => Some(address),
        IpAddr::V6(_) => None, // Phones have no IPv6.
    });
    let gnbs = gnbs.collect();
    let allow = configuration.n6.allow.clone();
    let gateway = match &configuration.n6.access {
        Access::Simulated => return Ok(None),
        Access::Sockets => Gateway::sockets(allow, gnbs)
            .map_err(|error| format!("cannot open the way to real networks: {error}"))?,
        Access::Tun(device) => Gateway::tun(device, allow, gnbs)?,
    };
    if !gateway.can_ping() {
        warn(format_args!(
            "pings of phones will not be answered, because the kernel does not let this program \
             send any. To solve it, see docs/run.md"
        ));
    }
    Ok(Some(gateway))
}

/// Notices after one to two minutes that a gNB is gone without a word. Until then, it cannot
/// come back. The defaults would need more than 15 minutes. If a message waits for its
/// confirmation, and always with the SCTP of the kernel, it takes 15 to 20 seconds.
fn sctp_config() -> Config {
    Config {
        heartbeat_interval: Duration::from_secs(5),
        max_timeout: Duration::from_secs(5),
        max_failures: 5,
        // Also of those who never say that they are a gNB.
        max_associations: 1024,
        ..Config::default()
    }
}

/// What a recording reveals about phones.
const fn personal_data(capture: &LiveCapture) -> &'static str {
    match (capture.real_identities, capture.user_packets) {
        (false, false) => {
            "where phones were and when, but not their permanent identities or packets"
        }
        (true, false) => "who the phones are, and where they were and when",
        (false, true) => "what phones sent and received, and where they were and when",
        (true, true) => {
            "who the phones are, what they sent and received, and where they were and when"
        }
    }
}

/// Warns if other machines or phones can do, read or reach more than somebody may expect. Other
/// programs of this machine can attach as a gNB too, but that is the default, which nobody opened.
fn warn_about_others(parsed: &Configuration, path: &Path) {
    if parsed.gnbs.is_none() && !is_local(parsed) {
        warn(format_args!(
            "every machine that reaches this one can attach as a gNB. To solve it, list yours \
             under gnbs in {}",
            path.display()
        ));
    }
    if has_open_links(parsed) {
        warn(format_args!(
            "N2 and N3 are not encrypted, so whoever is on the way to a gNB can read the keys \
             of phones, and read and change what they send and receive. To solve it, protect \
             them as docs/run.md describes, and then set protected_links to true in {}",
            path.display()
        ));
    }
    if let Some(metrics) = open_page(parsed) {
        warn(format_args!(
            "every machine that reaches {metrics} can read the measurements, see docs/run.md"
        ));
    }
    if let Some(reach) = what_phones_reach(parsed) {
        warn(format_args!("{reach}"));
    }
}

/// Says what the configuration opens for phones, if anything. It cannot say what an entry of the
/// user opens: some addresses stay closed, and which ones changes with those of the machine.
fn what_phones_reach(configuration: &Configuration) -> Option<String> {
    let n6 = &configuration.n6;
    if n6.access == Access::Simulated {
        return None;
    }
    let public = "phones can reach every public address";
    if n6.allow.is_empty() {
        return Some(format!("{public}, see docs/run.md"));
    }
    let allow: Vec<_> = n6.allow.iter().map(ToString::to_string).collect();
    let allow = allow.join(", ");
    Some(format!(
        "{public}. These entries of n6.allow can open more, see docs/run.md: {allow}"
    ))
}

/// Where others can read the measurements, if they can.
fn open_page(configuration: &Configuration) -> Option<SocketAddr> {
    configuration.metrics.filter(|it| !it.ip().is_loopback())
}

/// Whether N2 and N3 leave this machine and nobody said that something protects them there.
fn has_open_links(configuration: &Configuration) -> bool {
    !configuration.protected_links && !is_local(configuration)
}

/// Whether only this machine can reach the core.
fn is_local(configuration: &Configuration) -> bool {
    let n2 = &configuration.n2.addresses;
    configuration.n3_address.is_loopback() && n2.iter().all(IpAddr::is_loopback)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::net::Ipv4Addr;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process;

    const KEYS: &str = "format: 1\nsubscribers: [{supi: imsi-999700000000001, \
                        k: 00112233445566778899aabbccddeeff, opc: 63bfa50ee6523365ff14c1f45f88737d}]\n";

    use super::*;

    /// Which would have its identity until then.
    #[test]
    fn a_gnb_that_is_gone_is_noticed() {
        for seed in 0..10 {
            let (gnb, amf) = ("192.0.2.1", "192.0.2.2");
            let mut net = network::Net::new(&[gnb], &[amf], &sctp_config(), seed);
            net.open();
            net.run(Duration::from_mins(1));
            net.down.push(network::ip(gnb));
            let gone = net.now;
            net.run_until(|net| net.amf.closed().is_some());
            let after = net.now.since(gone).as_secs();
            assert!((60..120).contains(&after), "{after} s");
        }
    }

    #[test]
    fn only_loopback_addresses_are_local() {
        let is_local = |more: &str| {
            let yaml = format!("format: 1\nnetwork: {{plmn: 999-70, slices: [1]}}\n{more}");
            is_local(&Configuration::parse(&yaml).unwrap())
        };
        assert!(is_local(""));
        assert!(!is_local("n2: {addresses: [127.0.0.5, 192.0.2.1]}"));
        assert!(!is_local("n3: {address: 192.0.2.1}"));
    }

    #[test]
    fn links_to_other_machines_are_open_until_somebody_protects_them() {
        let has_open_links = |more: &str| {
            let yaml = format!("format: 1\nnetwork: {{plmn: 999-70, slices: [1]}}\n{more}");
            has_open_links(&Configuration::parse(&yaml).unwrap())
        };
        assert!(!has_open_links(""));
        assert!(has_open_links("n2: {addresses: [192.0.2.1]}"));
        assert!(has_open_links("n3: {address: 192.0.2.1}"));
        assert!(!has_open_links(
            "n2: {addresses: [192.0.2.1]}\nprotected_links: true"
        ));
    }

    #[test]
    fn a_page_on_loopback_is_not_open_to_others() {
        let open_page = |more: &str| {
            let yaml = format!("format: 1\nnetwork: {{plmn: 999-70, slices: [1]}}\n{more}");
            open_page(&Configuration::parse(&yaml).unwrap()).map(|it| it.to_string())
        };
        assert_eq!(open_page(""), None);
        assert_eq!(open_page("metrics: {}"), None);
        assert_eq!(open_page("metrics: {address: '::1'}"), None);
        let open = open_page("metrics: {address: 0.0.0.0}");
        assert_eq!(open.as_deref(), Some("0.0.0.0:9464"));
    }

    #[test]
    fn what_the_configuration_opens_for_phones_is_named() {
        let reach = |n6: &str| {
            let yaml = format!("format: 1\nnetwork: {{plmn: 999-70, slices: [1]}}\nn6: {n6}");
            what_phones_reach(&Configuration::parse(&yaml).unwrap())
        };
        assert_eq!(reach("{}"), None);
        let public = "phones can reach every public address";
        let alone = format!("{public}, see docs/run.md");
        assert_eq!(reach("{access: sockets}").as_ref(), Some(&alone));
        assert_eq!(
            reach("{access: tun, device: rusty0}").as_ref(),
            Some(&alone)
        );
        let more = "{access: sockets, allow: [192.168.1.0/24, 10.0.0.1]}";
        let entries = "192.168.1.0/24, 10.0.0.1/32";
        let expected = format!(
            "{public}. These entries of n6.allow can open more, see docs/run.md: {entries}"
        );
        assert_eq!(reach(more), Some(expected));
    }

    /// The table in JSON Lines grows with each event.
    const FLOOD: &str = "interfaces: [n3], tables: [jsonl, parquet]";

    #[test]
    fn a_flood_prints_little_and_does_not_hide_the_rest() {
        flood(false);
    }

    #[test]
    fn what_was_not_printed_is_counted_at_the_end_too() {
        flood(true);
    }

    fn flood(ends_soon: bool) {
        let yaml = "format: 1\nnetwork: {plmn: 999-70, slices: [1]}\n";
        let parsed = Configuration::parse(yaml).unwrap();
        let secrets = KeyFile::parse(KEYS, &parsed).unwrap();
        let mut core = LiveCore::new(&parsed, &secrets, System::default(), 0).unwrap();
        let names = core.names.clone();
        let mut printed = Vec::new();
        let mut observers = Observers {
            printer: Brief::new(&names, &mut printed),
            recording: None,
            gateway: None,
            page: None,
            names: &names,
            size_limit: 0,
            has_warned_of_gap: false,
            has_warned: false,
            failure: None,
        };
        core.sim.run_until(Time::ZERO, &mut observers);
        for sender in 0..1000_u32 {
            // Each packet has another sender, which is easy to forge.
            let peer = LiveCore::<System>::n3_peer(Ipv4Addr::from_bits(0xC000_0200 + sender));
            let packet = vec![0x30, 0xff, 0, 0, 0, 0, 0, 1];
            let message = Message::N3(TunnelDatagram::new(packet));
            core.sim.send(peer, UPF, message, &mut observers);
        }
        let gnb = LiveCore::<System>::n2_peer(1);
        core.sim
            .send(gnb, AMF, Message::N2(vec![0; 4]), &mut observers);
        for _ in 0..150 {
            let note = || News::Note("someone is connected".to_owned());
            tell(&mut core.sim, vec![note()], &mut observers);
        }
        if ends_soon {
            core.sim.run_until(Time::ZERO, &mut observers);
            observers.finish().unwrap();
        } else {
            let next = Time::from_nanos(1_000_000_000);
            core.sim.run_until(next, &mut observers);
            observers.flush(next).unwrap();
            observers.flush(next).unwrap();
            drop(observers);
        }

        let text = String::from_utf8(printed).unwrap();
        let lines = |of: &str| text.lines().filter(|line| line.contains(of)).count();
        assert!(text.lines().count() < 350, "{text}");
        assert!(lines("  amf ") > 0, "{text}");
        assert!(text.contains("connection-1  sends"), "{text}");
        assert_eq!(lines("more lines"), 3, "{text}");
        assert_eq!(lines("someone is connected"), 100, "{text}");
        assert!(text.contains("n2        50 more lines"), "{text}");
        assert!(
            text.contains("senders on N3  900 more lines in one second"),
            "{text}"
        );
        let of_upf = text.lines().filter(|line| line.contains("  upf "));
        assert_eq!(of_upf.count(), 101, "{text}");
    }

    #[test]
    fn a_flood_ends_a_recording_and_the_core_goes_on() {
        for beside in [None, Some(Queue::live(false)), Some(Queue::live(true))] {
            ends_at_its_limit(FLOOD, 0, true, beside, false);
        }
    }

    /// Ctrl+C ends the core while so much waits to be recorded that it reaches the limit.
    #[test]
    fn a_recording_can_be_full_at_the_end() {
        for can_complete in [true, false] {
            for beside in [None, Some(Queue::live(false)), Some(Queue::live(true))] {
                ends_at_its_limit(FLOOD, 2, can_complete, beside, true);
            }
        }
    }

    /// As on a disk that is full at the end. The core goes on, and the program says it when it ends.
    #[test]
    fn a_full_recording_that_cannot_be_completed_is_an_error_at_the_end() {
        for beside in [None, Some(Queue::live(false)), Some(Queue::live(true))] {
            ends_at_its_limit(FLOOD, 1, false, beside, false);
        }
    }

    /// They are only written at the end, but count from the start.
    #[test]
    fn measurements_end_a_recording_and_the_core_goes_on() {
        for beside in [None, Some(Queue::live(false)), Some(Queue::live(true))] {
            ends_at_its_limit("measure_every: 1ms", 10, true, beside, false);
        }
    }

    /// Between two packets of a flood pass so many milliseconds. It cannot be completed if its
    /// directory is gone.
    fn ends_at_its_limit(
        capture: &str,
        pause: u64,
        can_complete: bool,
        beside: Option<Queue>,
        is_interrupted: bool,
    ) {
        let yaml = format!(
            "format: 1\nnetwork: {{plmn: 999-70, slices: [1]}}\n\
             capture: {{{capture}, size_limit_mib: 1}}\n"
        );
        let parsed = Configuration::parse(&yaml).unwrap();
        let secrets = KeyFile::parse(KEYS, &parsed).unwrap();
        let mut core = LiveCore::new(&parsed, &secrets, System::default(), 0).unwrap();
        let (names, addresses) = (core.names.clone(), core.addresses.clone());
        let directory = std::env::temp_dir().join(format!(
            "rusty-core-limit-{pause}-{}-{}",
            beside.is_some(),
            process::id()
        ));
        let options = Options {
            readers: Readers::OnlyUser,
            limit: Some(parsed.capture.size_limit),
            beside,
            joined: None,
            is_made: false,
        };
        let new =
            |create| Recorder::live(&parsed, &yaml, [], names.clone(), addresses.clone(), create);
        let recording = Recording::start(&directory, &options, new).unwrap();
        let rights = fs::metadata(&directory).unwrap().permissions().mode();
        assert_eq!(rights & 0o777, 0o700);
        let mut printed = Vec::new();
        let mut observers = Observers {
            printer: Brief::new(&names, &mut printed),
            recording: Some((&directory, recording)),
            gateway: None,
            page: None,
            names: &names,
            size_limit: parsed.capture.size_limit,
            has_warned_of_gap: false,
            has_warned: false,
            failure: None,
        };
        if !can_complete {
            fs::remove_dir_all(&directory).unwrap();
        }

        // Packets for a tunnel that does not exist, as a stranger could send them.
        let peer = LiveCore::<System>::n3_peer(Ipv4Addr::new(192, 0, 2, 1));
        let packet = [0x30, 0xff, 0, 0, 0, 0, 0, 1];
        let mut sent = 0;
        while observers.recording.is_some() && !(is_interrupted && sent == 9_999) {
            sent += 1;
            // On its own thread, it can take longer until it is full.
            assert!(sent < 10_000 || beside.is_some() && sent < 1_000_000);
            let message = Message::N3(TunnelDatagram::new(packet.to_vec()));
            core.sim.send(peer, UPF, message, &mut observers);
            let next = core.sim.now().after(Duration::from_millis(pause));
            core.sim.run_until(next, &mut observers);
            if !is_interrupted {
                observers.flush(core.sim.now()).unwrap();
            }
        }
        if is_interrupted {
            assert!(observers.recording.is_some());
            let result = observers.finish();
            assert_eq!(result.is_ok(), can_complete, "{result:?}");
            let manifest = fs::read_to_string(directory.join("manifest.json"));
            assert_eq!(manifest.is_ok(), can_complete);
            if can_complete {
                assert!(manifest.unwrap().contains("reached_limit"));
                fs::remove_dir_all(&directory).unwrap();
            }
            return;
        }
        if can_complete {
            let content = fs::read_dir(&directory).unwrap();
            let total: u64 = content
                .map(|file| file.unwrap().metadata().unwrap().len())
                .sum();
            assert!((1 << 20..9 << 17).contains(&total), "{total}");
            let manifest = fs::read_to_string(directory.join("manifest.json")).unwrap();
            let manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
            assert_eq!(manifest["reached_limit"]["recording_octets"], 1 << 20);
            if capture == FLOOD {
                let events = fs::read_to_string(directory.join("events.jsonl")).unwrap();
                assert!(events.ends_with("}\n"));
            }
            fs::remove_dir_all(&directory).unwrap();
        }

        let message = Message::N3(TunnelDatagram::new(packet.to_vec()));
        core.sim.send(peer, UPF, message, &mut observers);
        observers.flush(core.sim.now()).unwrap();
        assert!(!directory.exists());
        let place = directory.display();
        let failure = observers.finish().err();
        let is_told = |text: String| text.starts_with(&format!("cannot record in {place}: "));
        assert_eq!(failure.is_some_and(is_told), !can_complete);
        assert!(
            String::from_utf8(printed)
                .unwrap()
                .contains("dropped a packet")
        );
    }
}
