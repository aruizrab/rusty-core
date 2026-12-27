//! Which addresses phones do not reach.

use std::collections::BTreeSet;
use std::io;
use std::net::{Ipv4Addr, UdpSocket};

use rusty_core_scenario::Block;

const fn block(first: [u8; 4], length: u8) -> Block {
    let [a, b, c, d] = first;
    Block::new(Ipv4Addr::new(a, b, c, d), length).expect("the first address of a range")
}

/// Every range that is not simply part of the internet (IETF RFC 6890 §2.2.2), and what else can
/// only be meant for the machine or its network.
const SPECIAL: [Block; 16] = [
    block([0, 0, 0, 0], 8),
    block([10, 0, 0, 0], 8),
    block([100, 64, 0, 0], 10),
    block([127, 0, 0, 0], 8),
    // Clouds and clusters tell their machines secrets at 169.254.169.254 and next to it.
    block([169, 254, 0, 0], 16),
    block([172, 16, 0, 0], 12),
    block([192, 0, 0, 0], 24),
    block([192, 0, 2, 0], 24),
    block([192, 88, 99, 0], 24),
    block([192, 168, 0, 0], 16),
    block([198, 18, 0, 0], 15),
    block([198, 51, 100, 0], 24),
    block([203, 0, 113, 0], 24),
    // Many machines at once (IETF RFC 5771).
    block([224, 0, 0, 0], 4),
    block([240, 0, 0, 0], 4),
    // Azure tells its machines secrets here, although the address is a public one:
    // https://learn.microsoft.com/azure/virtual-network/what-is-ip-address-168-63-129-16
    block([168, 63, 129, 16], 32),
];

/// Whether an entry of the user can open anything that is closed. An address alone can be one of
/// this machine or of a gNB.
pub(in crate::run) fn can_open(entry: Block) -> bool {
    entry.is_one() || SPECIAL.iter().any(|range| entry.is_inside(*range))
}

/// Decides where phones can send packets.
pub(super) struct Doorkeeper {
    /// What the user opened.
    pub(super) allow: Vec<Block>,
    /// The addresses of the gNBs that the user listed.
    pub(super) gnbs: BTreeSet<Ipv4Addr>,
}

impl Doorkeeper {
    /// Whether phones can reach the address.
    ///
    /// Something in a special range is open only if the user opened a part of that range, or
    /// all of it. So nobody opens it by accident with a range that is much larger. An address of
    /// this machine or of a gNB is a range of its own.
    pub(super) fn opens(&self, address: Ipv4Addr) -> bool {
        let is_open = |range: Block| {
            let mut allow = self.allow.iter();
            allow.any(|it| it.contains(address) && it.is_inside(range))
        };
        let mut special = SPECIAL.iter().filter(|range| range.contains(address));
        let is_radio = self.gnbs.contains(&address);
        special.all(|range| is_open(*range))
            && (is_open(Block::one(address)) || !(is_radio || is_ours(address)))
    }
}

/// Whether this machine has the address. Asking each time finds those that it got a moment ago.
fn is_ours(address: Ipv4Addr) -> bool {
    // Only then can a socket have it.
    !is_elsewhere(UdpSocket::bind((address, 0)))
}

/// Whether the kernel says that another machine has the address. Any other error, such as too
/// many open files, says nothing about that, so the address stays closed.
fn is_elsewhere<T>(bound: io::Result<T>) -> bool {
    bound.is_err_and(|error| error.kind() == io::ErrorKind::AddrNotAvailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GNB: [u8; 4] = [100, 0, 0, 1];
    const GNB_NEARBY: [u8; 4] = [192, 168, 1, 20];

    fn opens(allow: &[&str], address: [u8; 4]) -> bool {
        let allow = allow.iter().map(|range| range.parse().unwrap()).collect();
        let gnbs = BTreeSet::from([GNB.into(), GNB_NEARBY.into()]);
        Doorkeeper { allow, gnbs }.opens(address.into())
    }

    #[test]
    fn only_public_addresses_are_open() {
        // The first and the last of each range.
        for (first, last) in [
            ([0, 0, 0, 0], [0, 255, 255, 255]),
            ([10, 0, 0, 0], [10, 255, 255, 255]),
            ([100, 64, 0, 0], [100, 127, 255, 255]),
            ([127, 0, 0, 0], [127, 255, 255, 255]),
            ([169, 254, 0, 0], [169, 254, 255, 255]),
            ([172, 16, 0, 0], [172, 31, 255, 255]),
            ([192, 0, 0, 0], [192, 0, 0, 255]),
            ([192, 0, 2, 0], [192, 0, 2, 255]),
            ([192, 88, 99, 0], [192, 88, 99, 255]),
            ([192, 168, 0, 0], [192, 168, 255, 255]),
            ([198, 18, 0, 0], [198, 19, 255, 255]),
            ([198, 51, 100, 0], [198, 51, 100, 255]),
            ([203, 0, 113, 0], [203, 0, 113, 255]),
            ([224, 0, 0, 0], [255, 255, 255, 255]),
            ([168, 63, 129, 16], [168, 63, 129, 16]),
        ] {
            assert!(!opens(&[], first), "{first:?}");
            assert!(!opens(&[], last), "{last:?}");
            // Nor does a range open them that is about everything.
            assert!(!opens(&["0.0.0.0/0"], first), "{first:?}");
        }
        for address in [
            [1, 0, 0, 0],
            [100, 63, 255, 255],
            [100, 128, 0, 0],
            [172, 15, 255, 255],
            [172, 32, 0, 0],
            [169, 253, 255, 255],
            [168, 63, 129, 17],
            [223, 255, 255, 255],
        ] {
            assert!(opens(&[], address), "{address:?}");
        }
    }

    #[test]
    fn the_user_can_open_more() {
        let lan = ["192.168.1.0/24", "10.0.0.0/8"];
        assert!(opens(&lan, [192, 168, 1, 77]));
        assert!(!opens(&lan, [192, 168, 2, 77]));
        assert!(opens(&lan, [10, 0, 0, 1]));
        // A wide range does not reach the secrets of the cloud.
        for wide in ["169.0.0.0/8", "128.0.0.0/1"] {
            assert!(!opens(&[wide], [169, 254, 169, 254]));
        }
        assert!(opens(&["169.254.169.254"], [169, 254, 169, 254]));
    }

    #[test]
    fn a_gnb_needs_an_entry_of_its_own() {
        assert!(!opens(&[], GNB));
        assert!(!opens(&["100.0.0.0/8"], GNB));
        assert!(opens(&["100.0.0.1"], GNB));
        assert!(!opens(&["192.168.1.0/24"], GNB_NEARBY));
        assert!(opens(&["192.168.1.0/24", "192.168.1.20"], GNB_NEARBY));
    }

    #[test]
    fn an_unclear_answer_of_the_kernel_opens_nothing() {
        let too_many_files = io::Error::from(rustix::io::Errno::MFILE);
        assert!(!is_elsewhere::<()>(Err(too_many_files)));
        assert!(!is_elsewhere(Ok(())));
        let elsewhere = UdpSocket::bind(("192.0.2.1", 0));
        assert!(is_elsewhere(elsewhere));
    }

    /// Tests can only be sure of this one address.
    #[test]
    fn an_address_of_this_machine_needs_an_entry_of_its_own() {
        let here = [127, 0, 0, 1];
        assert!(!opens(&["127.0.0.0/8"], here));
        assert!(!opens(&["127.0.0.0/31"], here));
        assert!(opens(&["127.0.0.1"], here));
    }
}
