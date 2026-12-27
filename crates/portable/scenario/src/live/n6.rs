//! The data network of a core in real time.

use std::fmt;
use std::net::Ipv4Addr;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, de::Error as _};
use serde_saphyr::Spanned;

use crate::file::{Problems, Word, present};

/// What phones reach through the UPF.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct N6 {
    /// How they reach it.
    pub access: Access,
    /// What they reach besides public addresses.
    pub allow: Vec<Block>,
}

/// How packets of phones leave the UPF.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Access {
    /// They do not. A simulated host answers them.
    #[default]
    Simulated,
    /// Through ordinary sockets of this program, which need no privileges.
    Sockets,
    /// Through the TUN device with this name, which somebody made for this program.
    Tun(String),
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AccessWord {
    #[default]
    Simulated,
    Sockets,
    Tun,
}

/// A range of addresses, such as `192.168.1.0/24`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    first: Ipv4Addr,
    /// How many bits all of its addresses have in common. At most 32.
    length: u8,
}

impl Block {
    /// The block with this address alone.
    #[must_use]
    pub const fn one(address: Ipv4Addr) -> Self {
        Self {
            first: address,
            length: 32,
        }
    }

    /// Whether it is an address alone.
    #[must_use]
    pub const fn is_one(self) -> bool {
        self.length == 32
    }

    /// The block that starts at this address. `None` if there is none with this length.
    #[must_use]
    pub const fn new(first: Ipv4Addr, length: u8) -> Option<Self> {
        let block = Self { first, length };
        if length <= 32 && first.to_bits() & !block.mask() == 0 {
            Some(block)
        } else {
            None
        }
    }

    /// Whether the address is in it.
    #[must_use]
    pub const fn contains(self, address: Ipv4Addr) -> bool {
        address.to_bits() & self.mask() == self.first.to_bits()
    }

    /// Whether all of it is in the other one, which can be the same.
    #[must_use]
    pub const fn is_inside(self, other: Self) -> bool {
        self.length >= other.length && other.contains(self.first)
    }

    const fn mask(self) -> u32 {
        // Shifting by all 32 bits is not possible.
        match u32::MAX.checked_shl(32 - self.length as u32) {
            Some(mask) => mask,
            None => 0,
        }
    }
}

impl fmt::Display for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.first, self.length)
    }
}

/// A text is not a [`Block`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidBlock;

impl fmt::Display for InvalidBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "expected an IPv4 address, or the first one of a range and its length, such as \
             192.168.1.0/24",
        )
    }
}

impl std::error::Error for InvalidBlock {}

impl FromStr for Block {
    type Err = InvalidBlock;

    fn from_str(text: &str) -> Result<Self, InvalidBlock> {
        let (first, length) = text.split_once('/').unwrap_or((text, "32"));
        let first = first.parse().map_err(|_| InvalidBlock)?;
        let length = length.parse().map_err(|_| InvalidBlock)?;
        Self::new(first, length).ok_or(InvalidBlock)
    }
}

impl<'de> Deserialize<'de> for Block {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(D::Error::custom)
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct N6File {
    #[serde(default, deserialize_with = "present")]
    access: Option<Spanned<Word<AccessWord>>>,
    #[serde(default, deserialize_with = "present")]
    device: Option<Spanned<String>>,
    #[serde(default)]
    allow: Vec<Spanned<Block>>,
}

impl N6File {
    fn access(&self) -> AccessWord {
        let access = self.access.as_ref();
        access.map_or_else(AccessWord::default, |word| word.value.0)
    }

    pub(super) fn check(&self, problems: &mut Problems) {
        match (&self.device, self.access()) {
            (Some(name), AccessWord::Tun) if !is_device_name(&name.value) => {
                let message = "a device has a name of 1 to 15 visible ASCII characters, without \
                               a slash or colon";
                problems.add(name.referenced, message.to_owned());
            }
            (Some(name), AccessWord::Simulated | AccessWord::Sockets) => {
                let message = "only a TUN device has a name. Set `access` to `tun` too";
                problems.add(name.referenced, message.to_owned());
            }
            _ => {}
        }
        if self.device.is_none()
            && let Some(access) = &self.access
            && access.value.0 == AccessWord::Tun
        {
            let message = "set `device` to the name of the TUN device too";
            problems.add(access.referenced, message.to_owned());
        }
        if self.access() == AccessWord::Simulated
            && let Some(first) = self.allow.first()
        {
            let message =
                "phones reach only a simulated host. Set `access` to `sockets` or `tun` too";
            problems.add(first.referenced, message.to_owned());
        }
    }
}

impl From<N6File> for N6 {
    fn from(file: N6File) -> Self {
        let access = match file.access() {
            AccessWord::Simulated => Access::Simulated,
            AccessWord::Sockets => Access::Sockets,
            AccessWord::Tun => Access::Tun(file.device.map_or_default(|name| name.value)),
        };
        let allow = file.allow.into_iter().map(|block| block.value).collect();
        Self { access, allow }
    }
}

/// Whether Linux could have a device with this name. It is part of a path in /sys.
fn is_device_name(name: &str) -> bool {
    let is_allowed = |it: u8| it.is_ascii_graphic() && !b"/:%".contains(&it);
    (1..=15).contains(&name.len()) && name.bytes().all(is_allowed) && name != "." && name != ".."
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(text: &str) -> Block {
        text.parse().unwrap()
    }

    #[test]
    fn a_block_is_read_as_it_is_written() {
        for text in ["192.168.1.0/24", "0.0.0.0/0", "128.0.0.0/1", "10.0.0.1/32"] {
            assert_eq!(block(text).to_string(), text);
        }
        assert_eq!(block("10.0.0.1").to_string(), "10.0.0.1/32");
        for text in [
            "",
            "192.168.1.1/24",
            "0.0.0.0/33",
            "10.0.0.0/",
            "10.0.0/8",
            "::1/128",
            "1.0.0.0/0",
        ] {
            assert_eq!(text.parse::<Block>(), Err(InvalidBlock), "{text}");
        }
    }

    #[test]
    fn a_block_ends_with_its_last_address() {
        for (range, first, last, others) in [
            (
                "192.168.2.0/23",
                [192, 168, 2, 0],
                [192, 168, 3, 255],
                [[192, 168, 1, 255], [192, 168, 4, 0]],
            ),
            (
                "10.0.0.1/32",
                [10, 0, 0, 1],
                [10, 0, 0, 1],
                [[10, 0, 0, 0], [10, 0, 0, 2]],
            ),
        ] {
            let range = block(range);
            assert!(range.contains(first.into()) && range.contains(last.into()));
            for other in others {
                assert!(!range.contains(other.into()));
            }
        }
        assert!(block("0.0.0.0/0").contains(Ipv4Addr::BROADCAST));
    }

    #[test]
    fn a_block_can_be_inside_another() {
        let is_inside = |a, b| block(a).is_inside(block(b));
        assert!(is_inside("10.1.0.0/16", "10.0.0.0/8"));
        assert!(is_inside("10.0.0.0/8", "10.0.0.0/8"));
        assert!(!is_inside("10.0.0.0/8", "10.0.0.0/9"));
        assert!(!is_inside("11.0.0.0/9", "10.0.0.0/8"));
    }
}
