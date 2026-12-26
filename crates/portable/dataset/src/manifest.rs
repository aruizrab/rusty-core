//! The manifest, and the checksums in it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, Write};

use rusty_core_scenario::Scenario;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::tables::{self, parquet};
use crate::version::{COMMIT, VERSION};

/// Version of the layout of the directory and of the files that are JSON. It changes when a reader
/// of the old layout would go wrong. A new file or a new key does not change it.
const FORMAT: u32 = 1;

/// The content of `manifest.json`. Nothing in it may depend on where or when the
/// scenario runs.
#[derive(Serialize)]
pub(crate) struct Manifest {
    format: u32,
    /// [`VERSION`].
    version: &'static str,
    /// [`COMMIT`].
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<&'static str>,
    /// [`Scenario::hash`]. Only a simulation has a scenario and a seed.
    #[serde(skip_serializing_if = "Option::is_none")]
    scenario: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
    /// Says so if the same version cannot make the same dataset again.
    #[serde(skip_serializing_if = "Clone::clone")]
    repeatable: bool,
    tables: Tables,
    /// Every other file of the dataset, by name.
    files: BTreeMap<&'static str, FileEntry>,
}

/// What somebody has to know about the event tables to read or repeat them.
#[derive(Serialize)]
struct Tables {
    /// [`tables::SCHEMA`].
    schema: u32,
    /// The program that wrote the Parquet file. Another version of it gives other octets.
    parquet_writer: &'static str,
}

#[derive(Serialize)]
pub(crate) struct FileEntry {
    octets: u64,
    sha256: String,
}

impl Manifest {
    pub(crate) fn new(scenario: &Scenario) -> Self {
        Self {
            scenario: Some(scenario.hash()),
            seed: Some(scenario.seed),
            repeatable: true,
            ..Self::live()
        }
    }

    /// For a run with radios outside, which nobody can repeat.
    pub(crate) fn live() -> Self {
        Self {
            format: FORMAT,
            version: VERSION,
            commit: COMMIT,
            scenario: None,
            seed: None,
            repeatable: false,
            tables: Tables {
                schema: tables::SCHEMA,
                parquet_writer: parquet::WRITER,
            },
            files: BTreeMap::new(),
        }
    }

    pub(crate) fn add(&mut self, name: &'static str, entry: FileEntry) {
        self.files.insert(name, entry);
    }
}

/// Counts and hashes what passes through it.
pub(crate) struct Hashing<W> {
    out: W,
    octets: u64,
    hash: Sha256,
}

impl<W: Write> Hashing<W> {
    pub(crate) fn new(out: W) -> Self {
        Self {
            out,
            octets: 0,
            hash: Sha256::new(),
        }
    }

    /// Makes sure that everything is written.
    pub(crate) fn finish(mut self) -> io::Result<(W, FileEntry)> {
        self.out.flush()?;
        let mut sha256 = String::new();
        for octet in self.hash.finalize() {
            write!(sha256, "{octet:02x}").expect("writing to a string never fails");
        }
        let octets = self.octets;
        Ok((self.out, FileEntry { octets, sha256 }))
    }
}

impl FileEntry {
    pub(crate) fn into_sha256(self) -> String {
        self.sha256
    }
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, octets: &[u8]) -> io::Result<usize> {
        let written = self.out.write(octets)?;
        self.octets += written as u64;
        self.hash.update(&octets[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}
