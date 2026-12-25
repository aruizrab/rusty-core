//! The measurements in the text format of `OpenMetrics` 1.0, which Prometheus reads.

use std::collections::BTreeMap;
use std::io::{self, BufWriter, Write};

use rusty_core_setup::{Measured, Measurement, Part};

/// Collects the values of a run. The format wants all values of a measurement together, so it
/// can only be written at the end.
#[derive(Default)]
pub(crate) struct OpenMetrics {
    /// The time in nanoseconds and the value.
    series: BTreeMap<(Measurement, Part), Vec<(u64, u64)>>,
}

impl OpenMetrics {
    /// The value of a counter is what was counted since the start, as Prometheus expects it.
    /// `time` is the end of the interval.
    pub(crate) fn add(&mut self, time: u64, measured: &Measured) {
        let key = (measured.what, measured.part.clone());
        let samples = self.series.entry(key).or_default();
        let mut value = measured.value;
        if measured.what.is_counter() {
            if samples.is_empty() {
                // Otherwise nobody sees that the first interval counted something.
                samples.push((time.saturating_sub(measured.interval_ns), 0));
            }
            value = value.saturating_add(samples.last().map_or(0, |(_, before)| *before));
        }
        samples.push((time, value));
    }

    /// Writes the whole file. `name` says what the node of a measurement is called.
    pub(crate) fn finish(
        &self,
        out: impl Write,
        name: impl Fn(Measurement) -> String,
    ) -> io::Result<()> {
        let mut text = BufWriter::new(out);
        let mut last = None;
        for ((what, part), samples) in &self.series {
            let family = family(*what);
            let (kind, suffix) = if what.is_counter() {
                ("counter", "_total")
            } else {
                ("gauge", "")
            };
            if last != Some(*what) {
                last = Some(*what);
                writeln!(text, "# TYPE {family} {kind}")?;
                writeln!(text, "# HELP {family} {} of TS 28.552", what.name())?;
            }
            let node = name(*what);
            let part = match part {
                Part::Whole => String::new(),
                Part::Slice(slice) => format!(",snssai=\"{slice}\""),
                Part::Cause(cause) => format!(",cause=\"{cause:?}\""),
            };
            let series = format!("{family}{suffix}{{node=\"{node}\"{part}}}");
            for (time, value) in samples {
                let (seconds, rest) = (time / 1_000_000_000, time % 1_000_000_000);
                writeln!(text, "{series} {value} {seconds}.{rest:09}")?;
            }
        }
        text.write_all(b"# EOF\n")?;
        text.flush()
    }
}

/// The name of a measurement in Prometheus. `Open5GS` builds its names in the same way, so
/// dashboards for it find the measurements that both have.
fn family(what: Measurement) -> String {
    // The names of the AMF and the SMF start with their kinds of management.
    let object = match what.name().split_once('.') {
        Some(("RM", _)) => "amffunction",
        Some(("SM", _)) => "smffunction",
        _ => "ep_n3",
    };
    let name = what.name().to_lowercase().replace('.', "_");
    format!("fivegs_{object}_{name}")
}
