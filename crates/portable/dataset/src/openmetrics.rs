//! The measurements in the text format of `OpenMetrics` 1.0, which Prometheus reads.

use std::collections::BTreeMap;
use std::io::{self, BufWriter, Write};

use rusty_core_node::{EventKind, NodeId, Observer, RunEvent};
use rusty_core_setup::{AnyNode, Event, Measured, Measurement, Message, Part, Timer};

use crate::node_name;

/// What the format wants at the end.
const END: &[u8] = b"# EOF\n";

/// Collects the values of a run. The format wants all values of a measurement together, so it
/// can only be written at the end.
#[derive(Default)]
pub(crate) struct OpenMetrics {
    /// The time in nanoseconds and the value.
    series: BTreeMap<(Measurement, NodeId, Part), Vec<(u64, u64)>>,
    /// How long their text will be.
    length: Length,
}

/// Counts the octets that are written to it.
#[derive(Default)]
struct Length(u64);

impl Write for Length {
    fn write(&mut self, octets: &[u8]) -> io::Result<usize> {
        self.0 += octets.len() as u64;
        Ok(octets.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl OpenMetrics {
    /// How many octets [`OpenMetrics::finish`] will write.
    pub(crate) const fn octets(&self) -> u64 {
        self.length.0 + END.len() as u64
    }

    /// The value of a counter is what was counted since the start, as Prometheus expects it.
    /// `time` is the end of the interval, and `name` what `node`, the one that is measured, is called.
    pub(crate) fn add(
        &mut self,
        time: u64,
        node: NodeId,
        name: &str,
        measured: &Measured,
    ) -> io::Result<()> {
        let (what, part) = (measured.what, &measured.part);
        let key = (what, node, part.clone());
        let has_header = self.series.contains_key(&key)
            || self.series.keys().any(|(other, _, _)| *other == what);
        let mut text = Text {
            out: &mut self.length,
            last: has_header.then_some(what),
        };
        let samples = self.series.entry(key).or_default();
        let mut value = measured.value;
        if measured.what.is_counter() {
            if samples.is_empty() {
                // Otherwise nobody sees that the first interval counted something.
                let start = time.saturating_sub(measured.interval_ns);
                text.sample(what, part, name, 0, Some(start))?;
                samples.push((start, 0));
            }
            value = value.saturating_add(samples.last().map_or(0, |(_, before)| *before));
        }
        text.sample(what, part, name, value, Some(time))?;
        samples.push((time, value));
        Ok(())
    }

    /// Writes the whole file. `name` says what the node of a measurement is called.
    pub(crate) fn finish(
        &self,
        out: impl Write,
        name: impl Fn(NodeId) -> String,
    ) -> io::Result<()> {
        let mut text = Text::new(BufWriter::new(out));
        for ((what, node, part), samples) in &self.series {
            let node = name(*node);
            for (time, value) in samples {
                text.sample(*what, part, &node, *value, Some(*time))?;
            }
        }
        text.end()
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
        let mut text = Text::new(Vec::new());
        for ((what, node, part), sample) in &self.series {
            // A gauge can be from an earlier interval, for example the mean time of
            // registrations if there was none since.
            if what.is_counter() || sample.end == self.end {
                let node = node_name(names, *node);
                text.sample(*what, part, &node, sample.value, None)
                    .expect("writing to memory never fails");
            }
        }
        text.end().expect("writing to memory never fails");
        String::from_utf8(text.out).expect("it is made of strings")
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

/// Writes samples, those of a measurement one after the other.
struct Text<W> {
    out: W,
    last: Option<Measurement>,
}

impl<W: Write> Text<W> {
    const fn new(out: W) -> Self {
        Self { out, last: None }
    }

    /// `node` is the name of the one that is measured, and `time` is in nanoseconds.
    fn sample(
        &mut self,
        what: Measurement,
        part: &Part,
        node: &str,
        value: u64,
        time: Option<u64>,
    ) -> io::Result<()> {
        let family = family(what);
        let (kind, suffix) = if what.is_counter() {
            ("counter", "_total")
        } else {
            ("gauge", "")
        };
        let out = &mut self.out;
        if self.last.replace(what) != Some(what) {
            writeln!(out, "# TYPE {family} {kind}")?;
            writeln!(out, "# HELP {family} {} of TS 28.552", what.name())?;
        }
        write!(out, "{family}{suffix}{{node=\"{node}\"")?;
        match part {
            Part::Whole => {}
            Part::Slice(slice) => write!(out, ",snssai=\"{slice}\"")?,
            Part::Cause(cause) => write!(out, ",cause=\"{cause:?}\"")?,
            Part::NotPrepared(Some(cause)) => write!(out, ",cause=\"{cause:?}\"")?,
            Part::NotPrepared(None) => out.write_all(b",cause=\"\"")?,
            Part::NotSetUp(cause) => write!(out, ",cause=\"{cause:?}\"")?,
            Part::Ended(reason) => write!(out, ",cause=\"{reason:?}\"")?,
        }
        write!(out, "}} {value}")?;
        if let Some(time) = time {
            let (seconds, rest) = (time / 1_000_000_000, time % 1_000_000_000);
            write!(out, " {seconds}.{rest:09}")?;
        }
        out.write_all(b"\n")
    }

    fn end(&mut self) -> io::Result<()> {
        self.out.write_all(END)?;
        self.out.flush()
    }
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
        _ => "ep_n3",
    };
    let name = what.name().to_lowercase().replace('.', "_");
    format!("fivegs_{object}_{name}")
}
