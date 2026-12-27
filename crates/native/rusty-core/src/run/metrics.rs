//! Answers Prometheus over HTTP with the measurements of the last interval.
//!
//! One thread serves all who ask, each only once, so nobody can make it remember much.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};

use super::PAUSE;
use super::inbox::Inbox;

/// How many can ask at the same time. More have to wait.
const MOST: usize = 16;
/// How long somebody can take to ask and to read the answer.
const PATIENCE: Duration = Duration::from_secs(5);
/// How many octets a question can have, and how many can follow it. Prometheus sends some hundred.
const LONGEST: usize = 8 * 1024;
/// The format of the answer, as Prometheus knows it.
const FORMAT: &str = "application/openmetrics-text; version=1.0.0; charset=utf-8";
const PLAIN: &str = "text/plain; charset=utf-8";

/// Where Prometheus asks.
pub(super) struct Page {
    listener: TcpListener,
    text: Mutex<String>,
}

impl Page {
    pub(super) fn open(address: SocketAddr) -> io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;
        let text = Mutex::new("# EOF\n".to_owned()); // Until the first interval ends.
        Ok(Self { listener, text })
    }

    /// Replaces what the next ones get.
    pub(super) fn show(&self, text: String) {
        *self.text.lock().unwrap_or_else(PoisonError::into_inner) = text;
    }

    fn text(&self) -> String {
        let text = self.text.lock().unwrap_or_else(PoisonError::into_inner);
        text.clone()
    }

    /// Answers until the core ends.
    pub(super) fn serve(&self, inbox: &Inbox) {
        let mut clients: Vec<Client> = Vec::new();
        while inbox.is_open() {
            self.wait(&clients);
            let now = Instant::now();
            while clients.len() < MOST {
                match self.listener.accept() {
                    Ok((stream, _)) => clients.extend(Client::new(stream, now)),
                    Err(error) => {
                        // For example too many open files. It would be the same right away.
                        if error.kind() != io::ErrorKind::WouldBlock {
                            thread::sleep(PAUSE);
                        }
                        break;
                    }
                }
            }
            clients.retain_mut(|client| {
                now < client.until && matches!(client.go_on(|| self.text()), Ok(Next::Wait))
            });
        }
    }

    /// Waits until somebody new asks or a client can go on, but not longer than a moment.
    fn wait(&self, clients: &[Client]) {
        let listener = (clients.len() < MOST).then(|| PollFd::new(&self.listener, PollFlags::IN));
        let clients = clients.iter().map(|client| {
            let flags = match client.state {
                State::Answers { .. } => PollFlags::OUT,
                State::Asks(_) | State::Leaves(_) => PollFlags::IN,
            };
            PollFd::new(&client.stream, flags)
        });
        let mut all: Vec<_> = listener.into_iter().chain(clients).collect();
        let pause = Timespec::try_from(PAUSE).expect("it is short");
        if poll(&mut all, Some(&pause)).is_err() {
            thread::sleep(PAUSE); // A signal, or no memory.
        }
    }
}

/// Somebody who asks.
struct Client {
    stream: TcpStream,
    until: Instant,
    state: State,
}

enum State {
    /// Has sent this so far.
    Asks(Vec<u8>),
    /// Gets this, of which so many octets are sent.
    Answers { octets: Vec<u8>, sent: usize },
    /// Has the whole answer. Closing before the other side does could take it away from there,
    /// if something that it sent was not read (RFC 9112 §9.6). It has sent so many octets more.
    Leaves(usize),
}

/// What comes next for a client.
enum Next {
    /// It has to send or read something first.
    Wait,
    /// Nothing.
    End,
}

impl Client {
    /// `None` if the connection is broken already.
    fn new(stream: TcpStream, now: Instant) -> Option<Self> {
        stream.set_nonblocking(true).ok()?;
        Some(Self {
            stream,
            until: now + PATIENCE,
            state: State::Asks(Vec::new()),
        })
    }

    /// Does all that is possible without waiting.
    fn go_on(&mut self, text: impl Fn() -> String) -> io::Result<Next> {
        let result = self.try_go_on(text);
        match result {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(Next::Wait),
            _ => result,
        }
    }

    fn try_go_on(&mut self, text: impl Fn() -> String) -> io::Result<Next> {
        let mut buffer = [0; 1024];
        loop {
            match &mut self.state {
                State::Asks(received) => {
                    let read = self.stream.read(&mut buffer)?;
                    if read == 0 {
                        return Ok(Next::End);
                    }
                    received.extend(&buffer[..read]);
                    if let Some(octets) = answer(received, &text) {
                        self.state = State::Answers { octets, sent: 0 };
                    }
                }
                State::Answers { octets, sent } => {
                    *sent += self.stream.write(&octets[*sent..])?;
                    if *sent == octets.len() {
                        self.stream.shutdown(Shutdown::Write)?;
                        self.state = State::Leaves(0);
                    }
                }
                State::Leaves(ignored) => {
                    let read = self.stream.read(&mut buffer)?;
                    *ignored += read;
                    // Whoever sends without an end would keep the others waiting.
                    if read == 0 || *ignored > LONGEST {
                        return Ok(Next::End);
                    }
                }
            }
        }
    }
}

/// What somebody gets who sent this, or nothing if there has to come more.
fn answer(received: &[u8], text: impl Fn() -> String) -> Option<Vec<u8>> {
    // Some end their lines without a CR, which is easy to accept (RFC 9112 §2.2).
    let mut line_ends = (0..received.len()).filter(|&at| received[at] == b'\n');
    let end = line_ends.find(|&at| {
        let rest = &received[at + 1..];
        rest.starts_with(b"\n") || rest.starts_with(b"\r\n")
    });
    if end.unwrap_or(received.len()) > LONGEST {
        return Some(refusal("431 Request Header Fields Too Large", ""));
    }
    let head = &received[..end?];
    let line = head.split(|&octet| octet == b'\n').next();
    let line = line.map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    let line = line.and_then(|line| std::str::from_utf8(line).ok());
    let words: Vec<_> = line.unwrap_or_default().split(' ').collect();
    let [method, target, version] = words[..] else {
        return Some(refusal("400 Bad Request", ""));
    };
    if !version.starts_with("HTTP/1.") {
        return Some(refusal("400 Bad Request", ""));
    }
    let path = target.split('?').next();
    Some(match (path, method) {
        (Some("/metrics"), "GET") => response("200 OK", FORMAT, "", &text(), true),
        (Some("/metrics"), "HEAD") => response("200 OK", FORMAT, "", &text(), false),
        (Some("/metrics"), _) => refusal("405 Method Not Allowed", "Allow: GET, HEAD\r\n"),
        _ => refusal("404 Not Found", ""),
    })
}

fn refusal(status: &str, header: &str) -> Vec<u8> {
    let text = format!("{status}. Measurements for Prometheus are at /metrics\n");
    response(status, PLAIN, header, &text, true)
}

/// `header` is one more, with its end of line.
fn response(status: &str, kind: &str, header: &str, text: &str, with_text: bool) -> Vec<u8> {
    let length = text.len();
    let text = if with_text { text } else { "" };
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\n{header}\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{text}"
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "a_total{node=\"amf\"} 1\n# EOF\n";

    /// Serves while the test asks.
    fn with_page(test: impl FnOnce(SocketAddr, &Page)) {
        struct End<'a>(&'a Inbox);
        impl Drop for End<'_> {
            fn drop(&mut self) {
                self.0.end();
            }
        }
        let page = Page::open(([127, 0, 0, 1], 0).into()).unwrap();
        let inbox = Inbox::default();
        thread::scope(|scope| {
            scope.spawn(|| page.serve(&inbox));
            let _end = End(&inbox);
            test(page.listener.local_addr().unwrap(), &page);
        });
    }

    fn connect(address: SocketAddr) -> TcpStream {
        let stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        stream
    }

    fn ask(address: SocketAddr, request: &str) -> String {
        let mut stream = connect(address);
        stream.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    #[test]
    fn prometheus_gets_what_is_shown_last() {
        with_page(|address, page| {
            let request = "GET /metrics HTTP/1.1\r\nHost: core\r\n\r\n";
            assert!(ask(address, request).ends_with("\r\n\r\n# EOF\n"));
            page.show(TEXT.to_owned());
            let answer = ask(address, request);
            assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
            assert!(answer.contains(&format!("\r\nContent-Type: {FORMAT}\r\n")));
            assert!(answer.contains(&format!("\r\nContent-Length: {}\r\n", TEXT.len())));
            assert!(answer.ends_with(&format!("\r\n\r\n{TEXT}")));
            let head = ask(address, &request.replace("GET", "HEAD"));
            assert_eq!(head + TEXT, answer);
        });
    }

    #[test]
    fn everything_else_is_refused() {
        let status = |request: &str| {
            let answer = answer(request.as_bytes(), || TEXT.to_owned())?;
            let answer = String::from_utf8(answer).unwrap();
            assert!(!answer.contains(TEXT) || answer.starts_with("HTTP/1.1 200"));
            Some(answer[9..12].to_owned())
        };
        let end = "HTTP/1.1\r\n\r\n";
        let long = "x".repeat(LONGEST);
        for (request, expected) in [
            (format!("GET /metrics?x=1 {end}"), Some("200")),
            (format!("GET / {end}"), Some("404")),
            (format!("GET /metrics/ {end}"), Some("404")),
            (format!("POST /metrics {end}"), Some("405")),
            (format!("GET /metrics x {end}"), Some("400")),
            ("GET /metrics HTTP/2.0\r\n\r\n".to_owned(), Some("400")),
            ("\r\n\r\n".to_owned(), Some("400")),
            ("GET /metrics HTTP/1.1\nHost: x\n\n".to_owned(), Some("200")),
            (
                "GET /metrics HTTP/1.1\r\nHost: x\n\r\n".to_owned(),
                Some("200"),
            ),
            ("GET /metrics HTTP/1.1\nHost: x\n".to_owned(), None),
            ("GET /metrics HTTP/1.1\r\n".to_owned(), None),
            (format!("GET /metrics HTTP/1.1\r\nx: {long}"), Some("431")),
            (format!("GET /{long} {end}"), Some("431")),
        ] {
            assert_eq!(status(&request).as_deref(), expected, "{request}");
        }
    }

    #[test]
    fn nobody_can_send_without_an_end() {
        with_page(|address, _| {
            let mut stream = connect(address);
            stream.write_all(b"GET /metrics HTTP/1.1\r\n\r\n").unwrap();
            let start = Instant::now();
            while stream.write_all(&[0; 1024]).is_ok() {
                assert!(start.elapsed() < PATIENCE / 2, "it still reads");
            }
        });
    }

    #[test]
    fn silent_ones_do_not_keep_others_out_for_long() {
        with_page(|address, _| {
            let silent: Vec<_> = (0..MOST).map(|_| connect(address)).collect();
            let start = Instant::now();
            // It also comes in several pieces.
            let mut stream = connect(address);
            for piece in ["GET /met", "rics HTTP/1.1\r", "\n\r\n"] {
                stream.write_all(piece.as_bytes()).unwrap();
                thread::sleep(Duration::from_millis(20));
            }
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            assert!(answer.starts_with("HTTP/1.1 200"));
            assert!(start.elapsed() > PATIENCE / 2, "nobody had to wait");
            for mut stream in silent {
                assert_eq!(stream.read(&mut [0]).unwrap(), 0);
            }
        });
    }
}
