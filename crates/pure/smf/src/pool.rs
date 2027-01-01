//! The addresses that phones get.

use core::{fmt, net::Ipv4Addr, time::Duration};

use rusty_core_node::NodeId;
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde::{Deserialize, Serialize};

use crate::policy::Share;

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

    /// The address so many places after the first one, in circles.
    fn at(self, place: u64) -> Ipv4Addr {
        let place = u32::try_from(place % self.len()).unwrap_or_default();
        Ipv4Addr::from_bits(self.first.to_bits() + place)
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
    /// Those of them that are here because this other UPF was full.
    for_others: BTreeMap<Ipv4Addr, NodeId>,
    /// How many there are in other pools because the UPF of this one was full.
    pub(crate) elsewhere: usize,
}

impl Pool {
    /// Takes an address, or `None` if all are in use.
    ///
    /// It goes through the range in circles, so an address that was given back is unused
    /// for as long as possible. Late packets for the last phone that had it then do not
    /// reach another one. `start` is the place of the first one, see [`first_place`].
    pub(crate) fn take(&mut self, range: AddressRange, start: u64) -> Option<Ipv4Addr> {
        if self.used.len() as u64 >= range.len() {
            return None;
        }
        let mut address = self
            .latest
            .map_or_else(|| range.at(start), |latest| range.after(latest));
        while !self.used.insert(address) {
            address = range.after(address);
        }
        self.latest = Some(address);
        Some(address)
    }

    /// How many addresses are in use, and for whom.
    pub(crate) fn share(&self) -> Share {
        Share {
            open: self.used.len(),
            for_others: self.for_others.len(),
            elsewhere: self.elsewhere,
        }
    }

    /// This address is only here because another UPF was full.
    pub(crate) fn takes_for(&mut self, address: Ipv4Addr, full: NodeId) {
        self.for_others.insert(address, full);
    }

    /// The address is free again. If it was here because another UPF was full, returns which one.
    pub(crate) fn give_back(&mut self, address: Ipv4Addr) -> Option<NodeId> {
        self.used.remove(&address);
        self.for_others.remove(&address)
    }
}

/// Where an SMF begins in each range that starts so long after everything else.
///
/// It does not know which addresses it gave out before a restart, but began earlier in the range
/// then. So it gets past them if it opened fewer than 10,000 sessions in a second, until the start has
/// gone round the range. After that, it can be among them, with the chance that their part of the range
/// gives. For tunnels, TS 23.527 §4.4.1 has the rule: "not immediately reused".
pub(crate) fn first_place(since: Duration) -> u64 {
    let of_last_second = since.subsec_micros() / 100;
    since
        .as_secs()
        .wrapping_mul(10_000)
        .wrapping_add(of_last_second.into())
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    const fn address(last: u8) -> Ipv4Addr {
        Ipv4Addr::new(10, 0, 0, last)
    }

    #[test]
    fn gives_each_address_to_one_phone() {
        let range = AddressRange::new(address(1), address(3)).unwrap();
        let mut pool = Pool::default();
        for last in 1..=3 {
            assert_eq!(pool.take(range, 0), Some(address(last)));
        }
        assert_eq!(pool.take(range, 0), None);
        pool.give_back(address(2));
        assert_eq!(pool.take(range, 0), Some(address(2)));
        assert_eq!(pool.take(range, 0), None);
    }

    #[test]
    fn uses_an_address_again_as_late_as_possible() {
        let range = AddressRange::new(address(1), address(3)).unwrap();
        let mut pool = Pool::default();
        for last in [1, 2, 3, 1] {
            assert_eq!(pool.take(range, 0), Some(address(last)));
            pool.give_back(address(last));
        }
    }

    #[test]
    fn begins_elsewhere_after_a_restart_but_gives_out_every_address() {
        let range = AddressRange::new(address(1), address(200)).unwrap();
        for (since, first) in [
            (Duration::ZERO, 1),
            (Duration::from_micros(99), 1),
            (Duration::from_micros(100), 2),
            (Duration::from_micros(19_900), 200),
            (Duration::from_millis(20), 1),
        ] {
            let start = first_place(since);
            let mut pool = Pool::default();
            let taken: Vec<_> = core::iter::from_fn(|| pool.take(range, start)).collect();
            assert_eq!(taken[0], address(first), "{since:?}");
            assert_eq!(BTreeSet::from_iter(taken).len(), 200, "{since:?}");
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
