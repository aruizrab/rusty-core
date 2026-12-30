//! The table as lines of JSON.

use std::borrow::Cow;
use std::io::{self, BufWriter, Write};

use super::Row;
use super::phones::{COLUMNS, PhoneRow};

/// Lines are written together once they have this many octets.
const MAX_WAITING: usize = 1 << 16;

pub(super) struct Lines<W> {
    out: W,
    /// Lines that are not written yet.
    waiting: Vec<u8>,
}

impl<W: Write> Lines<W> {
    pub(super) const fn new(out: W) -> Self {
        Self {
            out,
            waiting: Vec::new(),
        }
    }

    pub(super) fn add(&mut self, row: &Row<'_>) -> io::Result<()> {
        write_row(&mut self.waiting, row)?;
        if self.waiting.len() >= MAX_WAITING {
            self.out.write_all(&self.waiting)?;
            self.waiting.clear();
        }
        Ok(())
    }

    /// Writes what is left.
    pub(super) fn finish(mut self) -> io::Result<W> {
        self.out.write_all(&self.waiting)?;
        Ok(self.out)
    }
}

/// The table of phones.
pub(super) struct PhoneLines<W> {
    out: W,
}

impl<W: Write> PhoneLines<W> {
    pub(super) const fn new(out: W) -> Self {
        Self { out }
    }

    pub(super) fn add(
        &mut self,
        phones: impl Iterator<Item = io::Result<PhoneRow>>,
    ) -> io::Result<()> {
        let mut out = BufWriter::with_capacity(MAX_WAITING, &mut self.out);
        let mut line = Vec::new();
        for row in phones {
            for (name, value) in COLUMNS.iter().zip(row?) {
                let Some(value) = value else { continue };
                let start = if line.is_empty() { '{' } else { ',' };
                write!(line, "{start}\"{name}\":")?;
                if *name == "values" {
                    line.extend(value.as_bytes());
                } else {
                    text(&mut line, b"", Some(&value))?;
                }
            }
            line.extend(b"}\n");
            out.write_all(&line)?;
            line.clear();
        }
        out.flush()
    }

    pub(super) fn finish(self) -> W {
        self.out
    }
}

/// Serde could do this too, but takes several times as long, and this is most of what a recorded
/// run writes.
fn write_row(line: &mut Vec<u8>, row: &Row<'_>) -> io::Result<()> {
    line.extend(b"{\"id\":");
    serde_json::to_writer(&mut *line, &row.id)?;
    number(line, br#","cause":"#, row.cause)?;
    number(line, br#","label":"#, row.label)?;
    number(line, br#","time_ns":"#, Some(row.time_ns))?;
    text(line, br#","node":"#, Some(&row.node))?;
    word(line, br#","kind":"#, Some(row.kind));
    text(line, br#","peer":"#, row.peer.as_deref())?;
    number(line, br#","timer":"#, row.timer)?;
    number(line, br#","expires_ns":"#, row.expires_ns)?;
    let content = &row.content;
    word(line, br#","interface":"#, content.interface);
    match &content.name {
        Some(Cow::Borrowed(name)) => word(line, br#","name":"#, Some(name)),
        name => text(line, br#","name":"#, name.as_deref())?,
    }
    if let Some(octets) = &content.octets {
        line.extend(br#","octets":""#);
        hexadecimal(line, octets);
        line.push(b'"');
    }
    if let Some(data) = &content.data {
        line.extend(br#","data":"#);
        line.extend(data.as_bytes());
    }
    line.extend(b"}\n");
    Ok(())
}

/// `key` is all that comes before the value, also in the next one.
#[inline]
fn number(line: &mut Vec<u8>, key: &[u8], value: Option<u64>) -> io::Result<()> {
    let Some(value) = value else { return Ok(()) };
    line.extend(key);
    Ok(serde_json::to_writer(line, &value)?)
}

/// A word of ours, which has nothing to escape.
#[inline]
fn word(line: &mut Vec<u8>, key: &[u8], value: Option<&'static str>) {
    let Some(value) = value else { return };
    line.extend(key);
    line.push(b'"');
    line.extend(value.as_bytes());
    line.push(b'"');
}

#[inline]
fn text(line: &mut Vec<u8>, key: &[u8], value: Option<&str>) -> io::Result<()> {
    let Some(value) = value else { return Ok(()) };
    line.extend(key);
    // Nearly every text is a plain name, for which this is faster.
    if value
        .bytes()
        .all(|octet| octet >= b' ' && octet != b'"' && octet != b'\\')
    {
        line.push(b'"');
        line.extend(value.as_bytes());
        line.push(b'"');
        return Ok(());
    }
    Ok(serde_json::to_writer(line, value)?)
}

fn hexadecimal(line: &mut Vec<u8>, octets: &[u8]) {
    let start = line.len();
    line.resize(start + 2 * octets.len(), 0);
    let (pairs, _) = line[start..].as_chunks_mut();
    for (pair, octet) in pairs.iter_mut().zip(octets) {
        // Without a table, so that the compiler can do many at once.
        *pair = [octet >> 4, octet & 0xF].map(|digit| {
            let letters = if digit > 9 { b'a' - b'0' - 10 } else { 0 };
            b'0' + digit + letters
        });
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::tables::Content;

    /// Whatever it looks for to escape, it has to agree with Serde.
    #[test]
    fn each_character_is_escaped_where_json_asks_for_it() {
        let every = (0..=0x100).filter_map(char::from_u32);
        for character in every.chain(['\u{2028}', '\u{FFFD}', '\u{1F4F1}']) {
            let value = format!("a{character}b");
            let mut line = Vec::new();
            text(&mut line, b"", Some(&value)).unwrap();
            assert_eq!(line, serde_json::to_vec(&value).unwrap(), "{character:?}");
        }
    }

    #[test]
    fn every_field_is_there_and_text_is_escaped() {
        let row = Row {
            id: 7,
            cause: Some(6),
            label: Some(5),
            time_ns: u64::MAX,
            node: "a \"b\"\\\n".into(),
            kind: "sent",
            peer: Some("gnb-1".into()),
            timer: Some(4),
            expires_ns: Some(3),
            content: Content {
                interface: Some("n2"),
                name: Some("Ä\"".to_owned().into()),
                octets: Some(vec![0x0F, 0xA0]),
                data: Some("{\"x\":1}".to_owned()),
            },
        };
        let mut lines = Lines::new(Vec::new());
        lines.add(&row).unwrap();
        let written = lines.finish().unwrap();
        let (line, end) = written.split_at(written.len() - 1);
        assert_eq!(end, b"\n");
        assert_eq!(
            serde_json::from_slice::<Value>(line).unwrap(),
            json!({ "id": 7, "cause": 6, "label": 5, "time_ns": u64::MAX, "node": "a \"b\"\\\n",
                "kind": "sent", "peer": "gnb-1", "timer": 4, "expires_ns": 3, "interface": "n2",
                "name": "Ä\"", "octets": "0fa0", "data": { "x": 1 } })
        );
    }
}
