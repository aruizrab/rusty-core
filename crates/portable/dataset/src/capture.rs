//! The capture of N2.

use std::collections::BTreeSet;
use std::io::{self, Write};

use rusty_core_codec::ngap;
use rusty_core_node::{EventId, NodeId, Time};

use crate::pcapng::PcapngWriter;
use crate::sctp::{Associations, Stream, address};

/// Writes every NGAP message once, when it is sent.
pub(crate) struct N2Capture<W> {
    file: PcapngWriter<W>,
    associations: Associations,
    /// The nodes whose names are in the file.
    named: BTreeSet<NodeId>,
}

impl<W: Write> N2Capture<W> {
    pub(crate) fn new(out: W) -> io::Result<Self> {
        Ok(Self {
            file: PcapngWriter::new(out, "n2")?,
            associations: Associations::default(),
            named: BTreeSet::new(),
        })
    }

    /// Adds a message. `octets` must hold no keys.
    pub(crate) fn sent(
        &mut self,
        (time, event): (Time, EventId),
        [from, to]: [NodeId; 2],
        octets: &[u8],
        name: impl Fn(NodeId) -> String,
    ) -> io::Result<()> {
        for node in [from, to] {
            if self.named.insert(node) {
                self.file.name(address(node), &name(node))?;
            }
        }
        let stream = match ngap::Message::decode(octets) {
            Ok(received) if received.message.is_ue_associated() => Stream::Phones,
            Ok(_) | Err(_) => Stream::Common,
        };
        let packets = self.associations.packets(from, to, stream, octets);
        // A message in several packets has its number at the first.
        let numbers = std::iter::once(Some(event)).chain(std::iter::repeat(None));
        for (packet, number) in packets.iter().zip(numbers) {
            self.file.packet(time, number, packet)?;
        }
        Ok(())
    }

    pub(crate) fn into_inner(self) -> W {
        self.file.into_inner()
    }
}
