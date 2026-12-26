//! The radio model gives the same levels on every platform. `cargo test` runs this natively,
//! and `scripts/check-repeatable.sh` also on wasm.

use std::fmt::Write as _;

use rusty_core_radio::{Cell, Environment, Position, RadioMap};
use sha2::{Digest, Sha256};

/// Changes when the model does. Then every recorded run with moving phones changes too.
const LEVELS: &str = "0be7efcdf2d42d3b7992972b99166d80fafe32d5655d2ad095e20652154edb2b";

#[cfg_attr(target_family = "wasm", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_family = "wasm"), test)]
fn the_radio_model_gives_the_same_levels() {
    let mut levels = Sha256::new();
    for environment in [
        Environment::RuralMacro,
        Environment::UrbanMacro,
        Environment::UrbanMicro,
    ] {
        let cell = |id, x, arfcn| Cell {
            id,
            position: Position { x, y: 0 },
            height: environment.antenna_height(),
            arfcn,
            power: 46,
            resource_blocks: 106,
            subcarrier_spacing: 15,
        };
        let cells = vec![
            cell(1, 0, 432_000),
            cell(2, 70_000, 432_000),
            cell(3, 9_999, 640_000),
        ];
        let map = RadioMap::new(7, environment, cells).unwrap();
        // Along a spiral, so that all distances and directions occur.
        for step in 0..20_000_i32 {
            let at = Position {
                x: step * (step % 7 - 3) * 5,
                y: step * (step % 5 - 2) * 7,
            };
            let rsrp: Vec<_> = (0..3)
                .map(|number| (number, map.rsrp(number, at).unwrap()))
                .collect();
            for (number, level) in &rsrp {
                levels.update(level.hundredths().to_be_bytes());
                let sinr = map.sinr(*number, &rsrp).unwrap();
                levels.update(sinr.hundredths().to_be_bytes());
            }
        }
    }
    let mut found = String::new();
    for octet in levels.finalize() {
        write!(found, "{octet:02x}").unwrap();
    }
    assert_eq!(found, LEVELS);
}
