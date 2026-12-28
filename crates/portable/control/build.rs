//! Makes the types of the messages from the protobuf definition.
//!
//! It also keeps the definition itself in the form in which programs read it. The compiler for
//! protobuf is a Rust crate, so nobody has to install one.

#![expect(
    clippy::disallowed_methods,
    reason = "nothing of this is in the library"
)]

use std::{env, error::Error, fs, path::Path};

const ROOT: &str = "proto";
const DEFINITION: &str = "rusty_core/control/v1alpha1/control.proto";

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed={ROOT}");
    let mut compiler = protox::Compiler::new([ROOT])?;
    // The comments are the help of the command `call`.
    compiler
        .include_imports(true)
        .include_source_info(true)
        .open_file(DEFINITION)?;
    let out = env::var("OUT_DIR")?;
    // Unlike `file_descriptor_set`, this keeps the options that say how a call looks in REST.
    fs::write(
        Path::new(&out).join("definition.binpb"),
        compiler.encode_file_descriptor_set(),
    )?;
    let mut files = compiler.file_descriptor_set();
    // Nothing in the imports is a message of the API.
    files.file.retain(|file| file.name() == DEFINITION);
    prost_build::compile_fds(files)?;
    Ok(())
}
