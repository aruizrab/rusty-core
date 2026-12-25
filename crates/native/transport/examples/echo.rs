//! Sends every message back to its sender, and prints what happens. The tests run it in
//! virtual machines, and it shows which SCTP a machine offers. Its timeouts are a tenth of
//! the usual ones, and it gives up sooner, so that the tests take less long.
//!
//! Usage: echo auto|user-space|kernel PORT ADDRESS...

use std::collections::VecDeque;
use std::convert::Infallible;
use std::error::Error;
use std::process::ExitCode;
use std::time::Duration;

use rusty_core_sctp::{Config, Event, SendError};
use rusty_core_transport::{Choice, Report, Settings, Transport};

fn main() -> ExitCode {
    let Err(error) = run();
    eprintln!("{error}");
    ExitCode::FAILURE
}

fn run() -> Result<Infallible, Box<dyn Error>> {
    let mut arguments = std::env::args().skip(1);
    let choice = match arguments.next().as_deref() {
        Some("auto") => Choice::Auto,
        Some("user-space") => Choice::UserSpace,
        Some("kernel") => Choice::Kernel,
        _ => return Err("usage: echo auto|user-space|kernel PORT ADDRESS...".into()),
    };
    let port = arguments.next().ok_or("needs a port")?.parse()?;
    let addresses = arguments.map(|address| address.parse());
    let usual = Config::default();
    let transport = Transport::open(Settings {
        choice,
        addresses: addresses.collect::<Result<_, _>>()?,
        port,
        config: Config {
            initial_timeout: usual.initial_timeout / 10,
            min_timeout: usual.min_timeout / 10,
            max_timeout: usual.max_timeout / 10,
            heartbeat_interval: usual.heartbeat_interval / 10,
            acknowledgement_delay: usual.acknowledgement_delay / 10,
            max_failures: 4,
            max_path_failures: 3,
            ..usual
        },
    })?;
    // Messages for which there is no room yet.
    let mut waiting = VecDeque::new();
    loop {
        let pause = (!waiting.is_empty()).then_some(Duration::from_millis(5));
        match transport.next(pause) {
            Some(Report::Status(status)) => println!("{status}"),
            Some(Report::Event(Event::Received {
                association,
                message,
            })) => waiting.push_back((association, message)),
            Some(Report::Event(event)) => println!("{event:?}"),
            None => {}
        }
        while let Some((association, message)) = waiting.pop_front() {
            match transport.send(association, message.clone()) {
                Ok(()) => {}
                Err(SendError::Full) => {
                    waiting.push_front((association, message));
                    break;
                }
                Err(error) => println!("{error}"),
            }
        }
    }
}
