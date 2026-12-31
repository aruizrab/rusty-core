//! Offers the control API to programs, until a signal ends it.

use std::fmt::Write as _;
use std::path::Path;

use getrandom::SysRng;
use getrandom::rand_core::TryRng as _;
use rusty_core_control::{Control, Limits};
use rusty_core_scenario::ServerConfiguration;
use rusty_core_server::{Server, Settings, Tls, Token};

use crate::failure::Failure;
use crate::record::Shelf;
use crate::{explain, print, read_input, warn_if_others_can_read};

/// Serves with this configuration, or else with one for this machine only.
pub(crate) fn serve(path: Option<&Path>) -> Result<(), Failure> {
    let parsed = match path {
        Some(path) => ServerConfiguration::parse(&read_input(path)?)
            .map_err(|it| Failure::wrong(explain(path, &it)))?,
        None => ServerConfiguration::default(),
    };
    // Other files are where the configuration is, wherever the program was started.
    let directory = path.and_then(Path::parent).unwrap_or(Path::new(""));
    let token_file = parsed.token_file.map(|file| directory.join(file));
    let (token, shown) = if let Some(file) = &token_file {
        let token = Token::new(read_input(file)?.trim_ascii().to_owned());
        let token =
            token.map_err(|error| Failure::wrong(format!("{}: {error}", file.display())))?;
        warn_if_others_can_read(file, "the token");
        (token, format!("token is in {}", file.display()))
    } else {
        let text = random_token()?;
        let shown = format!("token {text}");
        let token = Token::new(text).map_err(|error| error.to_string())?;
        (token, shown)
    };
    let tls = match parsed.tls {
        Some(files) => {
            let chain = directory.join(files.chain);
            let key = directory.join(files.key);
            let tls = Tls::new(read_input(&chain)?.as_bytes(), read_input(&key)?.as_bytes());
            let tls = tls.map_err(|error| {
                Failure::wrong(format!("{}, {}: {error}", chain.display(), key.display()))
            });
            warn_if_others_can_read(&key, "a key");
            Some(tls?)
        }
        None => None,
    };

    let scheme = if tls.is_some() { "https" } else { "http" };
    let cannot_listen = |error| format!("cannot listen at {}: {error}", parsed.listen);
    let server = Server::open(Settings {
        listen: parsed.listen,
        names: parsed.names,
        token,
        tls,
    });
    let server = server.map_err(cannot_listen)?;
    let address = server.address().map_err(cannot_listen)?;
    let usual = Limits::default();
    let mut control = Control::new(Limits {
        events: parsed.limits.events.unwrap_or(usual.events),
        time: parsed.limits.time.unwrap_or(usual.time),
        memory_octets: parsed.limits.memory.unwrap_or(usual.memory_octets),
        ..usual
    });
    // Written at once, because a program may stop to read once it knows the address and the token.
    let mut lines = format!("listening at {scheme}://{address}\n{shown}\n");
    if let Some(recordings) = &parsed.recordings {
        let directory = directory.join(&recordings.directory);
        let shown = directory.display().to_string();
        let shelf = Shelf::new(directory, recordings);
        let shelf = shelf.map_err(|error| {
            let message = format!("cannot record in {shown}: {error}");
            Failure::of(error.kind(), message)
        })?;
        writeln!(lines, "recordings go to {shown}").map_err(|error| error.to_string())?;
        control = control.with_recordings(Box::new(shelf));
    }
    print(format_args!("{lines}"))?;
    server.run(control, end());
    Ok(())
}

/// 256 random bits, so nobody can guess it.
fn random_token() -> Result<String, String> {
    let mut octets = [0; 32];
    let random = SysRng.try_fill_bytes(&mut octets);
    random.map_err(|error| format!("cannot get random numbers for a token: {error}"))?;
    let mut text = String::new();
    for octet in octets {
        write!(text, "{octet:02x}").map_err(|error| error.to_string())?;
    }
    Ok(text)
}

/// Waits until somebody interrupts the program.
async fn end() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminated) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = terminated.recv() => (),
                _ = tokio::signal::ctrl_c() => (),
            }
            return;
        }
    }
    #[expect(
        clippy::let_underscore_must_use,
        reason = "if this cannot be waited for, the program ends too"
    )]
    let _ = tokio::signal::ctrl_c().await;
}
