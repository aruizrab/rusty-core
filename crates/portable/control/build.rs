//! Makes the types of the messages from the protobuf definition.
//!
//! It also keeps the definition itself in the form in which programs read it. The compiler for protobuf is a Rust crate, so nobody has to install one.

#![expect(
    clippy::disallowed_methods,
    reason = "nothing of this is in the library"
)]

use std::{env, error::Error, fs, path::Path};

use prost::Message as _;

const ROOT: &str = "proto";
const DEFINITION: &str = "proto/rusty_core/control/v1alpha1/control.proto";

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed={ROOT}");
    let files = protox::compile([DEFINITION], [ROOT])?;
    let out = env::var("OUT_DIR")?;
    fs::write(
        Path::new(&out).join("definition.binpb"),
        files.encode_to_vec(),
    )?;
    prost_build::compile_fds(files)?;
    Ok(())
}
