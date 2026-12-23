//! Command-line entry point. It only reports its version until the first
//! network function exists.

fn main() {
    println!("rusty-core {}", env!("CARGO_PKG_VERSION"));
}
