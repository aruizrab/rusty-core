//! The measurements in the text format of `OpenMetrics` 1.0, which Prometheus reads.

use std::io::{self, BufWriter, Write};

use rusty_core_node::{EventKind, NodeId, Observer, RunEvent};
use rusty_core_setup::{AnyNode, Event, Measured, Measurement, Message, Part, Timer};
use rusty_core_types::collections::BTreeMap;

use crate::node_name;

/// What the format wants at the end.
const END: &str = "# EOF\n";

const SECOND: u64 = 1_000_000_000;

/// Collects the values of a run. The format wants all values of a measurement together, so it
/// can only be written at the end.
#[derive(Default)]
pub(crate) struct OpenMetrics {
    series: BTreeMap<(Measurement, NodeId, Part), Series>,
    /// How long their text will be.
    length: u64,
}

struct Series {
    /// What each of its lines begins with.
    name: String,
    /// The time in nanoseconds and the value.
    samples: Vec<(u64, u64)>,
}

impl OpenMetrics {
    /// How many octets [`OpenMetrics::finish`] will write.
    pub(crate) const fn octets(&self) -> u64 {
        self.length + END.len() as u64
    }

    /// The value of a counter is what was counted since the start, as Prometheus expects it.
    /// `time` is the end of the interval, and `names` says what to call the nodes.
    pub(crate) fn add(
        &mut self,
        time: u64,
        node: NodeId,
        names: &BTreeMap<NodeId, String>,
        measured: &Measured,
    ) {
        let (what, part) = (measured.what, &measured.part);
        let key = (what, node, part.clone());
        if !self.series.contains_key(&key) {
            if !self.series.keys().any(|(other, _, _)| *other == what) {
                self.length += header(what).len() as u64;
            }
            let mut series = Series {
                name: name(what, node, part, names),
                samples: Vec::new(),
            };
            if what.is_counter() {
                // Otherwise nobody sees that the first interval counted something.
                let start = time.saturating_sub(measured.interval_ns);
                self.length += series.add(start, 0);
            }
            self.series.insert(key.clone(), series);
        }
        if let Some(series) = self.series.get_mut(&key) {
            let mut value = measured.value;
            if what.is_counter() {
                let before = series.samples.last().map_or(0, |(_, before)| *before);
                value = value.saturating_add(before);
            }
            self.length += series.add(time, value);
        }
    }

    /// Writes the whole file.
    pub(crate) fn finish(&self, out: impl Write) -> io::Result<()> {
        let mut out = BufWriter::new(out);
        let mut last = None;
        for ((what, _, _), Series { name, samples }) in &self.series {
            if last.replace(*what) != Some(*what) {
                out.write_all(header(*what).as_bytes())?;
            }
            for (time, value) in samples {
                let (seconds, rest) = (time / SECOND, time % SECOND);
                writeln!(out, "{name} {value} {seconds}.{rest:09}")?;
            }
        }
        out.write_all(END.as_bytes())?;
        out.flush()
    }
}

impl Series {
    /// The answer is how long the line will be.
    fn add(&mut self, time: u64, value: u64) -> u64 {
        self.samples.push((time, value));
        let digits = |number: u64| u64::from(number.checked_ilog10().unwrap_or(0)) + 1;
        let signs = "  .000000000\n".len();
        (self.name.len() + signs) as u64 + digits(value) + digits(time / SECOND)
    }
}

/// The measurements of the last interval of a core in real time, for a Prometheus that asks for
/// them while it runs. Let it watch the run from the start.
///
/// They have the names and values that the file `metrics.txt` of the dataset will have, but no times,
/// because Prometheus notes when it asked.
#[derive(Default)]
pub struct CurrentMetrics {
    series: BTreeMap<(Measurement, NodeId, Part), Sample>,
    /// When the last interval ended, in nanoseconds.
    end: u64,
    has_changed: bool,
}

struct Sample {
    value: u64,
    /// When its interval ended.
    end: u64,
}

impl CurrentMetrics {
    /// The text for Prometheus, if an interval ended since the last call. `names` says what to
    /// call the nodes.
    pub fn take_changed(&mut self, names: &BTreeMap<NodeId, String>) -> Option<String> {
        std::mem::take(&mut self.has_changed).then(|| self.text(names))
    }

    fn text(&self, names: &BTreeMap<NodeId, String>) -> String {
        let mut text = String::new();
        let mut last = None;
        for ((what, node, part), sample) in &self.series {
            // A gauge can be from an earlier interval, for example the mean time of
            // registrations if there was none since.
            if what.is_counter() || sample.end == self.end {
                if last.replace(*what) != Some(*what) {
                    text += &header(*what);
                }
                let value = sample.value.to_string();
                text.extend([&name(*what, *node, part, names), " ", &value, "\n"]);
            }
        }
        text + END
    }

    fn add(&mut self, end: u64, node: NodeId, measured: &Measured) {
        let key = (measured.what, node, measured.part.clone());
        let sample = self.series.entry(key).or_insert(Sample { value: 0, end });
        sample.value = if measured.what.is_counter() {
            sample.value.saturating_add(measured.value)
        } else {
            measured.value
        };
        sample.end = end;
        self.end = end;
        self.has_changed = true;
    }
}

impl Observer<AnyNode> for CurrentMetrics {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Measured(measured)) = event.kind {
            self.add(event.time.as_nanos(), event.node, measured);
        }
    }
}

/// What comes before the samples of a measurement.
fn header(what: Measurement) -> String {
    let (family, name) = (family(what), what.name());
    let kind = if what.is_counter() {
        "counter"
    } else {
        "gauge"
    };
    let of = if is_own(what) {
        "Rusty Core"
    } else {
        "TS 28.552"
    };
    format!("# TYPE {family} {kind}\n# HELP {family} {name} of {of}\n")
}

/// What a sample is called: what is measured, at which node, and which part of it.
fn name(what: Measurement, node: NodeId, part: &Part, names: &BTreeMap<NodeId, String>) -> String {
    let suffix = if what.is_counter() { "_total" } else { "" };
    let node = node_name(names, node);
    let mut name = format!("{}{suffix}{{node=\"{node}\"", family(what));
    let mut add = |label: &str, value: String| {
        name.extend([",", label, "=\"", &value, "\""]);
    };
    match part {
        Part::Whole => {}
        Part::Slice(slice) => add("snssai", slice.to_string()),
        Part::Cause(cause) => add("cause", format!("{cause:?}")),
        Part::NotPrepared(Some(cause)) => add("cause", format!("{cause:?}")),
        Part::NotPrepared(None) => add("cause", String::new()),
        Part::NotSetUp(cause) => add("cause", format!("{cause:?}")),
        Part::Ended(reason) => add("cause", format!("{reason:?}")),
        Part::Limit(limit, peer) => {
            add("limit", format!("{limit:?}"));
            if let Some(peer) = peer {
                add("peer", node_name(names, *peer).into_owned());
            }
        }
    }
    name + "}"
}

/// Whether the measurement is our own, because TS 28.552 has none.
fn is_own(what: Measurement) -> bool {
    what.name().starts_with("Limit.")
}

/// The name of a measurement in Prometheus. `Open5GS` builds its names in the same way, so
/// dashboards for it find the measurements that both have.
fn family(what: Measurement) -> String {
    // The names of the AMF, the SMF and gNBs start with their kinds of management.
    let object = match what.name().split_once('.') {
        _ if what == Measurement::SetupFailures => "nrcellcu",
        _ if what == Measurement::PacketsLostToGnb => "ep_ngu",
        Some(("RM", _)) => "amffunction",
        Some(("SM", _)) => "smffunction",
        Some(("MM" | "RRC", _)) => "nrcellcu",
        _ if what.name().contains("N9") => "ep_n9",
        Some(("RRU" | "DRB", _)) => "nrcelldu",
        _ => "ep_n3",
    };
    let name = what.name().to_lowercase().replace('.', "_");
    if is_own(what) {
        return format!("rusty_core_{name}");
    }
    format!("fivegs_{object}_{name}")
}
