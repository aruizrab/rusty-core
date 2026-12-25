//! The event tables: one row for each event of a run.
//!
//! `docs/datasets.md` describes the columns. Both formats have the same rows.

pub(crate) mod parquet;

use std::collections::BTreeMap;
use std::io::{self, Write};

use rusty_core_codec::{
    gtpu,
    nas::{self, Pdu},
    ngap,
    pfcp::{self, delivery::Datagram},
    traffic::{IpPacket, TunnelDatagram},
};
use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_node::{EventId, EventKind, Input, NodeId, Observed, RunEvent};
use rusty_core_setup::{Event, Message, Timer};
use serde::{Serialize, Serializer};
use serde_json::{Value, json};

use self::parquet::ParquetTable;
use crate::node_name;

/// Version of the columns and of what they mean. What is in `name` and `data` follows
/// the types of the program and is not covered.
pub(crate) const SCHEMA: u32 = 1;

/// One event. A field that does not apply is absent.
#[derive(Debug, Serialize)]
struct Row {
    id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    cause: Option<u64>,
    time_ns: u64,
    node: String,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    peer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timer: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_ns: Option<u64>,
    #[serde(flatten)]
    content: Content,
}

/// What was sent, set or reported.
#[derive(Debug, Default, PartialEq, Serialize)]
struct Content {
    #[serde(skip_serializing_if = "Option::is_none")]
    interface: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(
        serialize_with = "hexadecimal",
        skip_serializing_if = "Option::is_none"
    )]
    octets: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
}

/// Both files.
pub(crate) struct Tables<W: Write + Send> {
    jsonl: W,
    parquet: ParquetTable<W>,
}

impl<W: Write + Send> Tables<W> {
    pub(crate) fn new(jsonl: W, parquet: W) -> io::Result<Self> {
        let parquet = ParquetTable::new(parquet)?;
        Ok(Self { jsonl, parquet })
    }

    pub(crate) fn add(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
        names: &BTreeMap<NodeId, String>,
    ) -> io::Result<()> {
        let row = Row::new(event, names)?;
        let mut line = serde_json::to_vec(&row)?;
        line.push(b'\n');
        self.jsonl.write_all(&line)?;
        self.parquet.add(row)
    }

    /// Completes the files, and returns the one with JSONL first.
    pub(crate) fn finish(self) -> io::Result<(W, W)> {
        Ok((self.jsonl, self.parquet.finish()?))
    }
}

impl Row {
    fn new(
        event: &RunEvent<'_, Message, Timer, Event>,
        names: &BTreeMap<NodeId, String>,
    ) -> io::Result<Self> {
        let cause = event.cause.map(EventId::as_u64);
        let mut row = Self {
            id: event.id.as_u64(),
            cause,
            time_ns: event.time.as_nanos(),
            node: node_name(names, event.node),
            kind: "",
            peer: None,
            timer: None,
            expires_ns: None,
            content: Content::default(),
        };
        match &event.kind {
            EventKind::Input(input) => {
                row.kind = match input {
                    Input::Start => "started",
                    Input::Message { .. } => "received",
                    Input::Timer(_) => "timer_expired",
                };
                row.input(input, names)?;
                if matches!(input, Input::Start) {
                    // `data` in other rows has numbers of nodes. This says whose they are.
                    row.content.data = Some(json!({ "number": event.node }));
                }
            }
            EventKind::Lost(input) => {
                row.kind = "lost";
                row.input(input, names)?;
            }
            EventKind::Sent { to, message } => {
                row.kind = "sent";
                row.peer = Some(node_name(names, *to));
                row.content = message_content(message.without_keys())?;
            }
            EventKind::TimerSet { at, timer } => {
                row.kind = "timer_set";
                row.timer = Some(row.id);
                row.expires_ns = Some(at.as_nanos());
                row.content = timer_content(timer)?;
            }
            EventKind::TimerCancelled { set } => {
                row.kind = "timer_cancelled";
                row.timer = Some(set.as_u64());
            }
            EventKind::Reported(report) => {
                row.kind = "reported";
                row.content = report_content(report)?;
            }
        }
        Ok(row)
    }

    /// Says what arrived. All of its content is in the row of its cause already.
    fn input(
        &mut self,
        input: &Input<Observed<'_, Message>, &Timer>,
        names: &BTreeMap<NodeId, String>,
    ) -> io::Result<()> {
        let content = match input {
            Input::Start => return Ok(()),
            Input::Message { from, message } => {
                self.peer = Some(node_name(names, *from));
                message_content(message.without_keys())?
            }
            Input::Timer(timer) => {
                self.timer = self.cause;
                timer_content(timer)?
            }
        };
        self.content = Content {
            octets: None,
            data: None,
            ..content
        };
        Ok(())
    }

    /// Roughly how much memory the parts of any length take.
    fn size(&self, data: Option<&String>) -> usize {
        self.content.octets.as_ref().map_or(0, Vec::len) + data.map_or(0, String::len)
    }
}

/// `message` must hold no keys.
fn message_content(message: Message) -> io::Result<Content> {
    Ok(match message {
        Message::N2(octets) => {
            let name = ngap::Message::decode(&octets).map(|received| received.message.name());
            on_wire("n2", name.ok(), octets)
        }
        Message::N3(TunnelDatagram {
            octets,
            marking,
            stands_for,
        }) => {
            let name = gtpu::Packet::decode(&octets).map(|packet| packet.message.name());
            let mut content = on_wire("n3", name.ok(), octets);
            if marking.is_some() || stands_for.is_some() {
                content.data = Some(json!({ "marking": marking, "stands_for": stands_for }));
            }
            content
        }
        Message::N4(Datagram(octets)) => {
            let name = pfcp::Message::decode(&octets).map(|received| received.message.body.name());
            on_wire("n4", name.ok(), octets)
        }
        Message::N6(IpPacket { octets, stands_for }) => {
            let mut content = on_wire("n6", None, octets);
            content.data = stands_for.map(|amount| json!({ "stands_for": amount }));
            content
        }
        Message::Namf(message) => in_words("namf", tagged(&message)?),
        Message::Nausf(message) => in_words("nausf", tagged(&message)?),
        Message::Nsmf(message) => in_words("nsmf", tagged(&message)?),
        Message::Nudm(message) => in_words("nudm", tagged(&message)?),
        Message::Command(command) => in_words("command", tagged(&command)?),
        Message::Uplink(uplink) => match uplink {
            Uplink::Connect { cause, s_tmsi, nas } => {
                let mut content = on_n1(nas.0);
                content.data = Some(json!({ "cause": cause, "s_tmsi": s_tmsi }));
                content
            }
            Uplink::Nas(nas) => on_n1(nas.0),
            Uplink::Data {
                session,
                flow,
                packet: IpPacket { octets, stands_for },
            } => {
                let mut content = on_wire("radio", Some("Data"), octets);
                content.data =
                    Some(json!({ "session": session, "flow": flow, "stands_for": stands_for }));
                content
            }
            Uplink::Release => in_words("radio", tagged(&Uplink::Release)?),
        },
        Message::Downlink(downlink) => match downlink {
            Downlink::Nas(nas) => on_n1(nas.0),
            Downlink::Data {
                session,
                packet: IpPacket { octets, stands_for },
            } => {
                let mut content = on_wire("radio", Some("Data"), octets);
                content.data = Some(json!({ "session": session, "stands_for": stands_for }));
                content
            }
            downlink @ (Downlink::Reject | Downlink::Release) => {
                in_words("radio", tagged(&downlink)?)
            }
        },
    })
}

/// A NAS message. Its name is unknown if it is encrypted, or marked as such.
fn on_n1(octets: Vec<u8>) -> Content {
    let plain = match Pdu::decode(&octets) {
        Ok(Pdu::Plain(plain)) => Some(plain),
        Ok(Pdu::Protected(message)) if !message.header().is_ciphered() => Some(message.payload()),
        Ok(Pdu::Protected(_)) | Err(_) => None,
    };
    let message = plain.and_then(|plain| nas::Message::decode(plain).ok());
    let name = message.map(|message| message.name());
    on_wire("n1", name, octets)
}

fn on_wire(interface: &'static str, name: Option<&str>, octets: Vec<u8>) -> Content {
    Content {
        interface: Some(interface),
        name: name.map(str::to_owned),
        octets: Some(octets),
        data: None,
    }
}

fn in_words(interface: &'static str, content: Content) -> Content {
    Content {
        interface: Some(interface),
        ..content
    }
}

fn timer_content(timer: &Timer) -> io::Result<Content> {
    match timer {
        Timer::Amf(timer) => tagged(timer),
        Timer::Ausf(timer) => tagged(timer),
        Timer::Smf(timer) => tagged(timer),
        Timer::Upf(timer) => tagged(timer),
        Timer::Gnb(timer) => tagged(timer),
        Timer::Phone(timer) => tagged(timer),
        Timer::Timeline(step) => Ok(Content {
            name: Some("StepDue".to_owned()),
            data: Some(serde_json::to_value(step)?),
            ..Content::default()
        }),
    }
}

fn report_content(report: &Event) -> io::Result<Content> {
    match report {
        Event::Amf(event) => tagged(event),
        Event::Ausf(event) => tagged(event),
        Event::Udm(event) => tagged(event),
        Event::Smf(event) => tagged(event),
        Event::Upf(event) => tagged(event),
        Event::DataNetwork(event) => tagged(event),
        Event::Gnb(event) => tagged(event),
        Event::Phone(event) => tagged(event),
        Event::Misdirected { .. } => tagged(report),
    }
}

/// Takes the value of an enum apart into the name of its variant and what is in it.
fn tagged(value: &impl Serialize) -> io::Result<Content> {
    let (name, data) = match serde_json::to_value(value)? {
        Value::String(name) => (name, Value::Null),
        Value::Object(fields) if fields.len() == 1 => {
            let mut fields = fields.into_iter();
            fields.next().ok_or_else(|| not_an_enum(""))?
        }
        other => return Err(not_an_enum(&other.to_string())),
    };
    Ok(Content {
        name: Some(name),
        data: (!data.is_null()).then_some(data),
        ..Content::default()
    })
}

fn not_an_enum(value: &str) -> io::Error {
    io::Error::other(format!("{value} does not say what it is"))
}

#[expect(clippy::ref_option, reason = "serde asks for this type")]
fn hexadecimal<S: Serializer>(octets: &Option<Vec<u8>>, to: S) -> Result<S::Ok, S::Error> {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let octets = octets.iter().flatten();
    let digits = octets.flat_map(|octet| [octet >> 4, octet & 0xF]);
    let text: String = digits
        .map(|digit| char::from(DIGITS[usize::from(digit)]))
        .collect();
    to.serialize_str(&text)
}
