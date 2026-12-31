//! The addresses that phones get.

use alloc::collections::BTreeSet;
use core::{fmt, net::Ipv4Addr};

use serde::{Deserialize, Serialize};

/// A range of IPv4 addresses, with both ends.
///
/// The SMF gives out every one of them. So leave out those that mean something else in the
/// data network, such as that of a router or for broadcast.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "(Ipv4Addr, Ipv4Addr)", into = "(Ipv4Addr, Ipv4Addr)")]
pub struct AddressRange {
    first: Ipv4Addr,
    last: Ipv4Addr,
}

impl AddressRange {
    /// The addresses from the first to the last.
    ///
    /// # Errors
    ///
    /// If the last one comes before the first.
    pub fn new(first: Ipv4Addr, last: Ipv4Addr) -> Result<Self, InvalidRange> {
        if last < first {
            return Err(InvalidRange);
        }
        Ok(Self { first, last })
    }

    /// Whether this is one of them.
    #[must_use]
    pub fn contains(self, address: Ipv4Addr) -> bool {
        (self.first..=self.last).contains(&address)
    }

    pub(crate) const fn first(self) -> Ipv4Addr {
        self.first
    }

    /// The address after another one. The first follows the last.
    fn after(self, address: Ipv4Addr) -> Ipv4Addr {
        if address < self.first || address >= self.last {
            return self.first;
        }
        Ipv4Addr::from_bits(address.to_bits() + 1)
    }

    pub(crate) fn overlaps(self, other: Self) -> bool {
        self.first <= other.last && other.first <= self.last
    }

    pub(crate) fn len(self) -> u64 {
        u64::from(self.last.to_bits() - self.first.to_bits()) + 1
    }
}

/// The last address of a range comes before the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidRange;

impl fmt::Display for InvalidRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the last address of a range comes before the first")
    }
}

impl core::error::Error for InvalidRange {}

impl TryFrom<(Ipv4Addr, Ipv4Addr)> for AddressRange {
    type Error = InvalidRange;

    fn try_from((first, last): (Ipv4Addr, Ipv4Addr)) -> Result<Self, InvalidRange> {
        Self::new(first, last)
    }
}

impl From<AddressRange> for (Ipv4Addr, Ipv4Addr) {
    fn from(range: AddressRange) -> Self {
        (range.first, range.last)
    }
}

/// Which addresses of a range are in use.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Pool {
    /// The latest one that was given out.
    latest: Option<Ipv4Addr>,
    used: BTreeSet<Ipv4Addr>,
}

impl Pool {
    /// Takes an address, or `None` if all are in use.
    ///
    /// It goes through the range in circles, so an address that was given back is unused
    /// for as long as possible. Late packets for the last phone that had it then do not
    /// reach another one.
    pub(crate) fn take(&mut self, range: AddressRange) -> Option<Ipv4Addr> {
        if self.used.len() as u64 >= range.len() {
            return None;
        }
        let mut address = self
            .latest
            .map_or(range.first, |latest| range.after(latest));
        while !self.used.insert(address) {
            address = range.after(address);
        }
        self.latest = Some(address);
        Some(address)
    }

    /// How many addresses are in use.
    pub(crate) fn used(&self) -> usize {
        self.used.len()
    }

    pub(crate) fn give_back(&mut self, address: Ipv4Addr) {
        self.used.remove(&address);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn address(last: u8) -> Ipv4Addr {
        Ipv4Addr::new(10, 0, 0, last)
    }

    #[test]
    fn gives_each_address_to_one_phone() {
        let range = AddressRange::new(address(1), address(3)).unwrap();
        let mut pool = Pool::default();
        for last in 1..=3 {
            assert_eq!(pool.take(range), Some(address(last)));
        }
        assert_eq!(pool.take(range), None);
        pool.give_back(address(2));
        assert_eq!(pool.take(range), Some(address(2)));
        assert_eq!(pool.take(range), None);
    }

    #[test]
    fn uses_an_address_again_as_late_as_possible() {
        let range = AddressRange::new(address(1), address(3)).unwrap();
        let mut pool = Pool::default();
        for last in [1, 2, 3, 1] {
            assert_eq!(pool.take(range), Some(address(last)));
            pool.give_back(address(last));
        }
    }

    #[test]
    fn ranges_overlap_if_they_share_an_address() {
        let range = |(first, last)| AddressRange::new(address(first), address(last)).unwrap();
        let middle = range((3, 6));
        for (other, expected) in [
            ((1, 2), false),
            ((1, 3), true),
            ((4, 5), true),
            ((1, 9), true),
            ((6, 9), true),
            ((7, 9), false),
        ] {
            assert_eq!(middle.overlaps(range(other)), expected, "{other:?}");
            assert_eq!(range(other).overlaps(middle), expected, "{other:?}");
        }
    }

    #[test]
    fn a_range_can_be_all_addresses_but_not_go_backwards() {
        let (lowest, highest) = (Ipv4Addr::UNSPECIFIED, Ipv4Addr::BROADCAST);
        let all = AddressRange::new(lowest, highest).unwrap();
        assert_eq!(all.len(), 1 << 32);
        assert_eq!(all.after(highest), lowest);
        assert_eq!(AddressRange::new(address(2), address(1)), Err(InvalidRange));
        let saved = serde_json::to_string(&(address(2), address(1))).unwrap();
        assert!(serde_json::from_str::<AddressRange>(&saved).is_err());
    }
}
