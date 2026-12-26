//! The parts of the pcapng file format that a capture needs
//! (draft-ietf-opsawg-pcapng-06).

use std::io::{self, Write};
use std::net::IpAddr;

use rusty_core_node::{EventId, Time};

use crate::version::VERSION;

/// What a packet in a capture starts with, by its number as a link type.
#[derive(Clone, Copy)]
pub(crate) enum LinkType {
    /// An IPv4 header.
    Ipv4 = 228,
    /// An IPv6 header.
    Ipv6 = 229,
    /// What Wireshark needs to know about a packet of a protocol that no other carries.
    ExportedPdu = 252,
}

/// Ends a list of options, and with it a list of names.
const END: (u16, &[u8]) = (0, &[]);

/// Writes a capture of one interface.
///
/// The time of a packet is its virtual time, as if the run began on 1 January 1970.
pub(crate) struct PcapngWriter<W> {
    out: W,
    /// The block that is made now. Kept, because memory of its own for each would take most of the
    /// time that a block takes.
    block: Vec<u8>,
}

impl<W: Write> PcapngWriter<W> {
    /// Starts a capture. `interface` is the name of what is captured. Wireshark shows the comment
    /// with what it knows about the file.
    pub(crate) fn new(
        out: W,
        interface: &str,
        link: LinkType,
        comment: Option<&str>,
    ) -> io::Result<Self> {
        let mut writer = Self {
            out,
            block: Vec::new(),
        };

        let section = writer.begin(0x0A0D_0D0A);
        section.extend(0x1A2B_3C4D_u32.to_le_bytes()); // Tells the byte order.
        section.extend(1_u16.to_le_bytes());
        section.extend(0_u16.to_le_bytes());
        section.extend(u64::MAX.to_le_bytes()); // The length is not known yet.
        let application = format!("rusty-core {VERSION}");
        let mut options = vec![(4, application.as_bytes())];
        options.extend(comment.map(|comment| (1, comment.as_bytes())));
        options.push(END);
        entries(section, &options);
        writer.end()?;

        let description = writer.begin(1);
        description.extend((link as u16).to_le_bytes());
        description.extend([0; 2]);
        description.extend(0_u32.to_le_bytes()); // No limit on the length of packets.
        let nanoseconds = (9, &[9][..]);
        entries(description, &[(2, interface.as_bytes()), nanoseconds, END]);
        writer.end()?;
        Ok(writer)
    }

    /// Says what to call an address from here on.
    pub(crate) fn name(&mut self, address: IpAddr, name: &str) -> io::Result<()> {
        let (kind, mut record) = match address {
            IpAddr::V4(address) => (1, address.octets().to_vec()),
            IpAddr::V6(address) => (2, address.octets().to_vec()),
        };
        record.extend(name.as_bytes());
        record.push(0);
        entries(self.begin(4), &[(kind, &record), END]);
        self.end()
    }

    /// Adds a packet. `event` becomes its identifier, which no other packet may have.
    /// Wireshark shows the comment.
    pub(crate) fn packet(
        &mut self,
        time: Time,
        event: Option<EventId>,
        comment: Option<&str>,
        packet: &[u8],
    ) -> io::Result<()> {
        let length = length(packet)?.to_le_bytes();
        let time = time.as_nanos().to_le_bytes();
        let (low, high) = time.split_at(4);
        let block = self.begin(6);
        block.extend([0; 4]); // The first and only interface.
        block.extend(high);
        block.extend(low);
        block.extend(length);
        block.extend(length);
        block.extend(packet);
        pad(block);
        if let Some(comment) = comment {
            entries(block, &[(1, comment.as_bytes())]);
        }
        if let Some(event) = event {
            entries(block, &[(5, &event.as_u64().to_le_bytes())]);
        }
        if comment.is_some() || event.is_some() {
            entries(block, &[END]);
        }
        self.end()
    }

    /// Hands back what it wrote to.
    pub(crate) fn into_inner(self) -> W {
        self.out
    }

    /// Begins a block. Its body goes into what this returns, and has to be padded.
    fn begin(&mut self, kind: u32) -> &mut Vec<u8> {
        self.block.clear();
        self.block.extend(kind.to_le_bytes());
        self.block.extend([0; 4]); // The length, which is not known yet.
        &mut self.block
    }

    /// Writes the block.
    fn end(&mut self) -> io::Result<()> {
        // It counts itself, at both ends.
        let length = length(&self.block)?.saturating_add(4).to_le_bytes();
        self.block[4..8].copy_from_slice(&length);
        self.block.extend(length);
        self.out.write_all(&self.block)
    }
}

/// Options and names have the same form: a code, a length and a padded value.
/// Values must be shorter than 64 KiB.
fn entries(block: &mut Vec<u8>, entries: &[(u16, &[u8])]) {
    for (code, value) in entries {
        let length = u16::try_from(value.len()).expect("only short values are written");
        block.extend(code.to_le_bytes());
        block.extend(length.to_le_bytes());
        block.extend(*value);
        pad(block);
    }
}

fn pad(block: &mut Vec<u8>) {
    block.resize(block.len().next_multiple_of(4), 0);
}

fn length(octets: &[u8]) -> io::Result<u32> {
    u32::try_from(octets.len()).map_err(|_| io::ErrorKind::InvalidInput.into())
}
