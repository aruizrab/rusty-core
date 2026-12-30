//! What messages and reports are called in the event tables.

use std::fmt;

use rusty_core_codec::{
    gtpu,
    nas::{self, Pdu},
    ngap::{self, NasPdu},
    pfcp::{self, delivery::Datagram},
    traffic::TunnelDatagram,
    xnap,
};
use rusty_core_gnb::{self as gnb, Downlink, Uplink};
use rusty_core_scenario::EventInterface;
use rusty_core_ue as ue;
use rusty_core_upf as upf;
use serde::ser::{self, Impossible, Serialize};

use crate::{Event, Message};

impl Message {
    /// Where a message is, as the event tables say it.
    #[must_use]
    pub const fn interface(&self) -> EventInterface {
        match self {
            Message::Uplink(Uplink::Connect { .. } | Uplink::Nas(_))
            | Message::Downlink(Downlink::Nas(_)) => EventInterface::N1,
            Message::Uplink(_)
            | Message::Downlink(_)
            | Message::UplinkNotSent(_)
            | Message::DownlinkNotSent(_) => EventInterface::Radio,
            Message::N2(_) | Message::N2Lost => EventInterface::N2,
            Message::N3(_) => EventInterface::N3,
            Message::N4(_) => EventInterface::N4,
            Message::N6(_) => EventInterface::N6,
            Message::Xn(_) | Message::XnU(_) => EventInterface::Xn,
            Message::Namf(_) => EventInterface::Namf,
            Message::Nausf(_) => EventInterface::Nausf,
            Message::Nchf(_) => EventInterface::Nchf,
            Message::Neir(_) => EventInterface::Neir,
            Message::Nnssf(_) => EventInterface::Nnssf,
            Message::Npcf(_) => EventInterface::Npcf,
            Message::Nsmf(_) => EventInterface::Nsmf,
            Message::Nudm(_) => EventInterface::Nudm,
            Message::Command(_)
            | Message::GnbCommand(_)
            | Message::AmfCommand(_)
            | Message::SmfCommand(_)
            | Message::NssfCommand(_)
            | Message::ChfCommand(_)
            | Message::PcfCommand(_) => EventInterface::Command,
        }
    }

    /// What the event tables call a message. `None` if they show no name, because it is encrypted or
    /// cannot be read.
    #[must_use]
    pub fn name(&self) -> Option<&'static str> {
        match self {
            Message::N2(octets) => Some(ngap::Message::decode(octets).ok()?.message.name()),
            Message::Xn(octets) => Some(xnap::Message::decode(octets).ok()?.message.name()),
            Message::N2Lost => of_variant(self),
            Message::N3(TunnelDatagram { octets, .. })
            | Message::XnU(TunnelDatagram { octets, .. }) => {
                Some(gtpu::Packet::decode(octets).ok()?.message.name())
            }
            Message::N4(Datagram(octets)) => {
                Some(pfcp::Message::decode(octets).ok()?.message.body.name())
            }
            Message::N6(_) => None,
            Message::Uplink(Uplink::Connect { nas, .. } | Uplink::Nas(nas))
            | Message::Downlink(Downlink::Nas(nas)) => of_nas(nas),
            Message::Uplink(uplink) => of_variant(uplink),
            Message::Downlink(downlink) => of_variant(downlink),
            Message::UplinkNotSent(_) | Message::DownlinkNotSent(_) => Some("NotSent"),
            Message::Namf(message) => of_variant(message),
            Message::Nausf(message) => of_variant(message),
            Message::Nchf(message) => of_variant(message),
            Message::Neir(message) => of_variant(message),
            Message::Nnssf(message) => of_variant(message),
            Message::Npcf(message) => of_variant(message),
            Message::Nsmf(message) => of_variant(message),
            Message::Nudm(message) => of_variant(message),
            Message::Command(command) => of_variant(command),
            Message::GnbCommand(command) => of_variant(command),
            Message::AmfCommand(command) => of_variant(command),
            Message::SmfCommand(command) => of_variant(command),
            Message::NssfCommand(command) => of_variant(command),
            Message::PcfCommand(command) => of_variant(command),
            Message::ChfCommand(command) => of_variant(command),
        }
    }
}

/// A message that its header calls encrypted has no name, also with the null algorithm.
fn of_nas(NasPdu(octets): &NasPdu) -> Option<&'static str> {
    let message = match Pdu::decode(octets).ok()? {
        Pdu::Plain(plain) => nas::Message::decode(plain),
        Pdu::Protected(message) if !message.header().is_ciphered() => {
            nas::Message::decode(message.payload())
        }
        Pdu::Protected(_) => return None,
    };
    Some(message.ok()?.name())
}

impl Event {
    /// Whether packets of a phone were dropped because they are more than it may send or receive, also if that is
    /// nothing any more, or nothing until the CHF grants more.
    #[must_use]
    pub const fn is_above_rate(&self) -> bool {
        matches!(
            self,
            Self::Upf(
                upf::Event::AboveRate { .. }
                    | upf::Event::Stopped { .. }
                    | upf::Event::AboveQuota { .. }
            ) | Self::Gnb(gnb::Event::AboveRate { .. })
                | Self::Phone(ue::Event::AboveRate { .. })
        )
    }

    /// What the event tables call a report of a node. `None` for what is no such report.
    #[must_use]
    pub fn name(&self) -> Option<&'static str> {
        match self {
            // As at every other limit.
            _ if self.is_above_rate() => Some("Dropped"),
            Event::Amf(event) => of_variant(event),
            Event::Ausf(event) => of_variant(event),
            Event::Udm(event) => of_variant(event),
            Event::Nssf(event) => of_variant(event),
            Event::Eir(event) => of_variant(event),
            Event::Pcf(event) => of_variant(event),
            Event::Chf(event) => of_variant(event),
            Event::Smf(event) => of_variant(event),
            Event::Upf(event) => of_variant(event),
            Event::DataNetwork(event) => of_variant(event),
            Event::Gnb(event) => of_variant(event),
            Event::Phone(event) => of_variant(event),
            Event::Misdirected { .. } => of_variant(self),
            Event::Step(_) | Event::Changed(_) | Event::Measured(_) | Event::Limit(_) => None,
        }
    }
}

/// The name of the variant that an enum has, as it is serialized. Nothing of its content is
/// looked at.
fn of_variant(value: &impl Serialize) -> Option<&'static str> {
    match value.serialize(VariantName) {
        Err(Found(name)) => name,
        Ok(never) => match never {},
    }
}

/// Serializes nothing, but stops with the name as soon as it hears it.
struct VariantName;

/// The name of a variant, if the value is one.
#[derive(Debug)]
struct Found(Option<&'static str>);

enum Never {}

impl fmt::Display for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.unwrap_or("no variant of an enum"))
    }
}

impl std::error::Error for Found {}

impl ser::Error for Found {
    fn custom<T: fmt::Display>(_: T) -> Self {
        Self(None)
    }
}

/// Everything that is no variant of an enum.
macro_rules! nothing {
    ($($method:ident($($type:ty),*) -> $output:ty;)*) => {
        $(fn $method(self, $(_: $type),*) -> Result<$output, Found> {
            Err(Found(None))
        })*
    };
}

impl ser::Serializer for VariantName {
    type Ok = Never;
    type Error = Found;
    type SerializeSeq = Impossible<Never, Found>;
    type SerializeTuple = Impossible<Never, Found>;
    type SerializeTupleStruct = Impossible<Never, Found>;
    type SerializeTupleVariant = Impossible<Never, Found>;
    type SerializeMap = Impossible<Never, Found>;
    type SerializeStruct = Impossible<Never, Found>;
    type SerializeStructVariant = Impossible<Never, Found>;

    nothing! {
        serialize_bool(bool) -> Never;
        serialize_i8(i8) -> Never;
        serialize_i16(i16) -> Never;
        serialize_i32(i32) -> Never;
        serialize_i64(i64) -> Never;
        serialize_u8(u8) -> Never;
        serialize_u16(u16) -> Never;
        serialize_u32(u32) -> Never;
        serialize_u64(u64) -> Never;
        serialize_f32(f32) -> Never;
        serialize_f64(f64) -> Never;
        serialize_char(char) -> Never;
        serialize_str(&str) -> Never;
        serialize_bytes(&[u8]) -> Never;
        serialize_none() -> Never;
        serialize_unit() -> Never;
        serialize_unit_struct(&'static str) -> Never;
        serialize_seq(Option<usize>) -> Self::SerializeSeq;
        serialize_tuple(usize) -> Self::SerializeTuple;
        serialize_tuple_struct(&'static str, usize) -> Self::SerializeTupleStruct;
        serialize_map(Option<usize>) -> Self::SerializeMap;
        serialize_struct(&'static str, usize) -> Self::SerializeStruct;
    }

    fn serialize_some<T: Serialize + ?Sized>(self, _: &T) -> Result<Never, Found> {
        Err(Found(None))
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: &T,
    ) -> Result<Never, Found> {
        Err(Found(None))
    }

    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
    ) -> Result<Never, Found> {
        Err(Found(Some(variant)))
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: &T,
    ) -> Result<Never, Found> {
        Err(Found(Some(variant)))
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, Found> {
        Err(Found(Some(variant)))
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, Found> {
        Err(Found(Some(variant)))
    }
}

#[cfg(test)]
mod tests {
    use rusty_core_scenario::{EXCHANGES, EventInterface, Kind, REPORTS};

    /// The names of the variants of an enum in this source, in alphabetical order.
    fn variants(source: &str, name: &str) -> Vec<String> {
        let start = format!("pub enum {name} {{\n");
        let (_, rest) = source.split_once(&start).expect("the enum is there");
        let (body, _) = rest.split_once("\n}").expect("the enum ends");
        let own = body.lines().filter_map(|line| line.strip_prefix("    "));
        let own = own.filter(|line| line.starts_with(|first: char| first.is_ascii_uppercase()));
        let name = |line: &str| {
            let end = line.find(|c: char| !c.is_ascii_alphanumeric());
            line[..end.unwrap_or(line.len())].to_owned()
        };
        let mut names: Vec<_> = own.map(name).collect();
        names.sort_unstable();
        names
    }

    /// A scenario could not wait for what is missing there.
    #[test]
    fn the_scenario_knows_every_report() {
        let sources = [
            ("amf", include_str!("../../../pure/amf/src/interface.rs")),
            ("ausf", include_str!("../../../pure/ausf/src/interface.rs")),
            ("udm", include_str!("../../../pure/udm/src/lib.rs")),
            ("smf", include_str!("../../../pure/smf/src/interface.rs")),
            ("nssf", include_str!("../../../pure/nssf/src/lib.rs")),
            ("pcf", include_str!("../../../pure/pcf/src/lib.rs")),
            ("chf", include_str!("../../../pure/chf/src/lib.rs")),
            ("eir", include_str!("../../../pure/eir/src/lib.rs")),
        ];
        let others = sources.map(|(name, source)| (Kind::Other(name), source));
        let kinds = [
            (
                Kind::Upf,
                include_str!("../../../pure/upf/src/interface.rs"),
            ),
            (
                Kind::Server,
                include_str!("../../../pure/data-network/src/lib.rs"),
            ),
            (Kind::Gnb, include_str!("../../../pure/gnb/src/message.rs")),
            (
                Kind::Phone,
                include_str!("../../../pure/ue/src/interface.rs"),
            ),
        ];
        assert_eq!(REPORTS.len(), others.len() + kinds.len());
        for (kind, source) in others.into_iter().chain(kinds) {
            let reports = REPORTS.iter().find(|reports| reports.node == kind);
            let mut names = variants(source, "Event");
            // See `Event::name`.
            for name in &mut names {
                if ["AboveRate", "Stopped", "AboveQuota"].contains(&name.as_str()) {
                    "Dropped".clone_into(name);
                }
            }
            names.sort_unstable();
            names.dedup();
            assert_eq!(reports.unwrap().names, names, "{kind:?}");
        }
    }

    #[test]
    fn the_scenario_knows_every_message() {
        let known = |interface: &str| {
            let exchanges = EXCHANGES.iter();
            let exchanges = exchanges.filter(|exchange| exchange.interface.as_str() == interface);
            let mut names = exchanges
                .flat_map(|exchange| exchange.names)
                .collect::<Vec<_>>();
            names.sort_unstable();
            names.dedup();
            names
        };
        for (interface, source) in [
            ("namf", include_str!("../../../pure/codec/src/sbi/namf.rs")),
            (
                "nausf",
                include_str!("../../../pure/codec/src/sbi/nausf.rs"),
            ),
            (
                "nnssf",
                include_str!("../../../pure/codec/src/sbi/nnssf.rs"),
            ),
            ("nchf", include_str!("../../../pure/codec/src/sbi/nchf.rs")),
            ("neir", include_str!("../../../pure/codec/src/sbi/neir.rs")),
            ("npcf", include_str!("../../../pure/codec/src/sbi/npcf.rs")),
            ("nsmf", include_str!("../../../pure/codec/src/sbi/nsmf.rs")),
            ("nudm", include_str!("../../../pure/codec/src/sbi/nudm.rs")),
        ] {
            assert_eq!(
                known(interface),
                variants(source, "Message").iter().collect::<Vec<_>>()
            );
        }

        let gnb = include_str!("../../../pure/gnb/src/message.rs");
        let mut on_radio = [variants(gnb, "Uplink"), variants(gnb, "Downlink")].concat();
        // The NAS messages are on N1.
        on_radio.retain(|name| !["Connect", "Nas"].contains(&name.as_str()));
        // What a cell gives back.
        on_radio.push("NotSent".to_owned());
        on_radio.sort_unstable();
        on_radio.dedup();
        assert_eq!(known("radio"), on_radio.iter().collect::<Vec<_>>());

        let mut commands = [
            include_str!("../../../pure/ue/src/interface.rs"),
            include_str!("../../../pure/amf/src/interface.rs"),
            include_str!("../../../pure/smf/src/interface.rs"),
            include_str!("../../../pure/nssf/src/lib.rs"),
            include_str!("../../../pure/pcf/src/lib.rs"),
            include_str!("../../../pure/chf/src/lib.rs"),
            include_str!("../../../pure/gnb/src/message.rs"),
        ]
        .map(|source| variants(source, "Command"))
        .concat();
        commands.sort_unstable();
        commands.dedup();
        assert_eq!(known("command"), commands.iter().collect::<Vec<_>>());
    }

    /// Those between gNBs and with the AMF. On Xn, there are also those of the tunnels.
    #[test]
    fn the_scenario_knows_every_message_of_a_gnb() {
        for (interface, count, source) in [
            (
                EventInterface::N2,
                30,
                include_str!("../../../pure/codec/src/ngap/messages.rs"),
            ),
            (
                EventInterface::Xn,
                25,
                include_str!("../../../pure/codec/src/xnap/messages.rs"),
            ),
        ] {
            let exchanges = EXCHANGES.iter().filter(|it| it.interface == interface);
            let known: Vec<_> = exchanges.flat_map(|exchange| exchange.names).collect();
            // Such as `HandoverRequest = 0 Initiating Reject {`.
            let messages = source.lines().filter_map(|line| {
                let (name, rest) = line.strip_prefix("    ")?.split_once(" = ")?;
                let is_message = rest.starts_with(|first: char| first.is_ascii_digit());
                (is_message && rest.ends_with('{')).then_some(name)
            });
            let messages: Vec<_> = messages.collect();
            assert!(messages.len() > count, "{messages:?}");
            for name in messages {
                assert!(known.contains(&&name), "{name}");
            }
        }
    }
}
