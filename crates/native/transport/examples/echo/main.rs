//! Sends every message back to its sender, and prints what happens. The tests run it in
//! virtual machines, and it shows which SCTP a machine offers.
//!
//! Usage: echo auto|user-space|kernel PORT ADDRESS...
//!
//! Some messages are commands: `shut down` and `abort` do that to the association, and `end`
//! ends the program. Its timeouts are a tenth of the usual ones, and it gives up sooner, so
//! that the tests take less long.

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    let result = linux::run();
    if let Err(error) = &result {
        eprintln!("{error}");
    }
    u8::from(result.is_err()).into()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("only for Linux");
}
