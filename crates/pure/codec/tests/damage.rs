//! Damage always makes a difference, and of every kind.

use rusty_core_codec::damage::damage;
use rusty_core_types::collections::BTreeSet;

#[test]
fn every_change_makes_a_difference() {
    // A simple generator is enough here (Knuth's MMIX).
    let mut state = 1_u64;
    let mut below = |bound: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) % bound
    };
    let mut lengths = BTreeSet::new();
    for length in [0, 1, 2, 40] {
        let original = vec![0xAB; length];
        for _ in 0..500 {
            let mut changed = original.clone();
            damage(&mut changed, &mut below);
            assert_ne!(changed, original);
            lengths.insert(changed.len());
        }
    }
    assert!(lengths.contains(&0) && lengths.contains(&44), "{lengths:?}");
}
