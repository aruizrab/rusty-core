//! Records datasets in the Web Worker of a page.
//!
//! It is a file of its own next to the live core of `crates/portable/browser`, because most pages
//! never record, and what writes Parquet tables is large. `crates/portable/browser/web/recorder.js`
//! is the program of the worker around it. `docs/browser.md` describes how a page uses both.

mod archive;
mod recording;

use rusty_core_control::Code;
use wasm_bindgen::prelude::wasm_bindgen;

pub use archive::tar_header;
pub use recording::{record_scenario, record_snapshot};

/// Why a recording failed.
#[wasm_bindgen]
#[derive(Debug)]
pub struct Failure {
    code: u8,
    message: String,
}

impl Failure {
    #[expect(
        clippy::needless_pass_by_value,
        reason = "`map_err` gives the error away"
    )]
    fn new(code: Code, error: impl ToString) -> Self {
        Self {
            code: code as u8,
            message: error.to_string(),
        }
    }
}

#[wasm_bindgen]
impl Failure {
    /// The number of a gRPC status.
    #[must_use]
    pub fn code(&self) -> u8 {
        self.code
    }

    /// What is wrong, for people.
    #[must_use]
    pub fn message(&self) -> String {
        self.message.clone()
    }
}
