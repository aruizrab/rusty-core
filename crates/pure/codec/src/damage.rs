//! Random damage to messages, for whoever tests how others cope with it.

use alloc::vec::Vec;

/// Makes one random change: another bit or octet, a few octets more, or an earlier end.
///
/// `below` gives a random number from 0 up to but not including its argument.
pub fn damage(octets: &mut Vec<u8>, below: &mut dyn FnMut(u64) -> u64) {
    let kind = if octets.is_empty() { 3 } else { below(4) };
    match kind {
        0 | 1 => {
            let difference = if kind == 0 {
                1 << below(8)
            } else {
                // Zero would change nothing.
                random_octet(below).max(1)
            };
            let place = place(octets.len(), below);
            if let Some(octet) = octets.get_mut(place) {
                *octet ^= difference;
            }
        }
        2 => {
            let end = place(octets.len(), below);
            octets.truncate(end);
        }
        _ => {
            let place = place(octets.len() + 1, below);
            for _ in 0..=below(4) {
                octets.insert(place, random_octet(below));
            }
        }
    }
}

fn place(bound: usize, below: &mut dyn FnMut(u64) -> u64) -> usize {
    let number = below(bound as u64);
    usize::try_from(number).expect("it is below a number of this type")
}

fn random_octet(below: &mut dyn FnMut(u64) -> u64) -> u8 {
    let [.., octet] = below(256).to_be_bytes();
    octet
}
