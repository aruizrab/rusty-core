use std::collections::VecDeque;
use std::error::Error;
use std::time::Duration;

use rusty_core_sctp::{AssociationId, Config, Event, Message, SendError};
use rusty_core_transport::{Choice, Report, Settings, Transport};
use rusty_core_types::collections::BTreeMap;

/// How many messages can wait for a peer that does not take them.
const MAX_WAITING: usize = 1000;

/// Runs until a peer ends it.
pub(crate) fn run() -> Result<(), Box<dyn Error>> {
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
            // `max_failures` stays at its default. With two links that lose packets, a few losses
            // in a row are already five timeouts.
            max_path_failures: 3,
            max_associations: 2,
            ..usual
        },
    })?;
    // Messages for which there is no room yet.
    let mut waiting = BTreeMap::<AssociationId, VecDeque<Message>>::new();
    loop {
        let pause = (!waiting.is_empty()).then_some(Duration::from_millis(5));
        match transport.next(pause) {
            Some(Report::Status(status)) => println!("{status}"),
            Some(Report::Unproven(address)) => println!("Unproven {address}"),
            Some(Report::Event(Event::Received {
                association,
                message,
            })) => match &message.payload[..] {
                b"shut down" => transport.shut_down(association),
                b"abort" => transport.abort(association),
                b"end" => return Ok(()),
                _ => waiting.entry(association).or_default().push_back(message),
            },
            Some(Report::Event(event)) => {
                println!("{event:?}");
                if let Event::Closed { association, .. } = event {
                    waiting.remove(&association);
                }
            }
            None => {}
        }
        waiting.retain(|&association, messages| {
            send(&transport, association, messages);
            if messages.len() > MAX_WAITING {
                println!("ends {association:?}, which takes nothing");
                transport.abort(association);
                return false;
            }
            !messages.is_empty()
        });
    }
}

/// Sends as many as there is room for.
fn send(transport: &Transport, association: AssociationId, messages: &mut VecDeque<Message>) {
    while let Some(message) = messages.pop_front() {
        match transport.send(association, message.clone()) {
            Ok(()) => {}
            Err(SendError::Full) => {
                messages.push_front(message);
                return;
            }
            Err(error) => println!("{error}"),
        }
    }
}
