//! What a recording of phones outside leaves out, so that it can be given away.

use std::collections::{BTreeMap, BTreeSet};

use rusty_core_codec::gtpu;
use rusty_core_codec::ngap;
use rusty_core_scenario::LiveCapture;
use rusty_core_setup::Message;
use rusty_core_types::{Imsi, Msin, Plmn, SchemeOutput, Suci, Supi};

/// Decides what somebody may read about phones.
#[derive(Default)]
pub(crate) struct Privacy {
    /// `None` if permanent identities are recorded as they are.
    pub(crate) names: Option<Names>,
    pub(crate) hides_packets: bool,
}

impl Privacy {
    pub(crate) fn new(
        capture: &LiveCapture,
        network: Plmn,
        subscribers: impl IntoIterator<Item = Supi>,
    ) -> Self {
        Self {
            names: (!capture.real_identities).then(|| Names::new(network, subscribers)),
            hides_packets: !capture.user_packets,
        }
    }

    /// The octets in a message as they may be recorded. Identities outside of them are in
    /// [`Names::replace_in`], because they have to be found in many places.
    pub(crate) fn apply(&mut self, message: Message) -> Message {
        match message {
            Message::N2(octets) => Message::N2(match &mut self.names {
                Some(names) => ngap::with_other_identities(&octets, &mut |home, msin| {
                    names.subscriber(home, msin)
                }),
                None => octets,
            }),
            Message::N3(mut datagram) if self.hides_packets => {
                hide_in_tunnel(&mut datagram.octets);
                Message::N3(datagram)
            }
            Message::N9(mut datagram) if self.hides_packets => {
                hide_in_tunnel(&mut datagram.octets);
                Message::N9(datagram)
            }
            Message::N4u(mut datagram) if self.hides_packets => {
                hide_in_tunnel(&mut datagram.octets);
                Message::N4u(datagram)
            }
            Message::XnU(mut datagram) if self.hides_packets => {
                hide_in_tunnel(&mut datagram.octets);
                Message::XnU(datagram)
            }
            Message::N6(mut packet) if self.hides_packets => {
                packet.octets.fill(0);
                Message::N6(packet)
            }
            // N4 and XnAP have no identities and no packets. Those of the other messages are text.
            Message::N2Lost
            | Message::N3(_)
            | Message::N9(_)
            | Message::Xn(_)
            | Message::XnU(_)
            | Message::N4(_)
            | Message::N4u(_)
            | Message::N6(_)
            | Message::Namf(_)
            | Message::Nausf(_)
            | Message::Neir(_)
            | Message::Nnssf(_)
            | Message::Npcf(_)
            | Message::Nsmf(_)
            | Message::Nudm(_)
            | Message::Command(_)
            | Message::AmfCommand(_)
            | Message::SmfCommand(_)
            | Message::NssfCommand(_)
            | Message::PcfCommand(_)
            | Message::GnbCommand(_)
            // The radio is outside, so these are only for simulated phones.
            | Message::Uplink(_)
            | Message::Downlink(_)
            | Message::UplinkNotSent(_)
            | Message::DownlinkNotSent(_) => message,
        }
    }
}

/// Makes the user packet in a GTP-U packet zero, and everything if that cannot be found.
fn hide_in_tunnel(octets: &mut [u8]) {
    let start = match gtpu::Packet::decode(octets).map(|packet| packet.message) {
        Ok(gtpu::Message::Data(data)) if octets.ends_with(data) => octets.len() - data.len(),
        Ok(gtpu::Message::Data(_)) | Err(_) => 0,
        Ok(_) => return,
    };
    octets[start..].fill(0);
}

/// Other identities for subscribers, which stay the same within a run.
///
/// Subscribers get numbers in the order in which they first appear. All phones that are no
/// subscribers share one, so that nobody can fill the memory with identities.
pub(crate) struct Names {
    network: Plmn,
    subscribers: BTreeSet<Supi>,
    /// The numbers of real subscribers, which nobody else may get.
    taken: BTreeSet<u64>,
    given: BTreeMap<Supi, u64>,
    strangers: u64,
    last: u64,
}

impl Names {
    /// All subscribers belong to `network`.
    fn new(network: Plmn, subscribers: impl IntoIterator<Item = Supi>) -> Self {
        let subscribers: BTreeSet<_> = subscribers.into_iter().collect();
        let numbers = subscribers.iter().filter_map(|supi| {
            let Supi::Imsi(imsi) = supi else {
                return None;
            };
            Some(number(imsi.msin(network)?))
        });
        let taken: BTreeSet<_> = numbers.collect();
        let strangers = free_from(0, &taken);
        Self {
            network,
            subscribers,
            taken,
            given: BTreeMap::new(),
            strangers,
            last: strangers,
        }
    }

    /// What to write instead of a subscriber of this home network. It has as many digits.
    fn subscriber(&mut self, home: Plmn, msin: Msin) -> Msin {
        let supi = Imsi::new(home, msin).map(Supi::Imsi).ok();
        let supi = supi.filter(|supi| home == self.network && self.subscribers.contains(supi));
        let number = match supi {
            Some(supi) => *self.given.entry(supi).or_insert_with(|| {
                self.last = free_from(self.last + 1, &self.taken);
                self.last
            }),
            None => self.strangers,
        };
        with_length(number, msin.digits().count())
    }

    fn supi(&mut self, supi: Supi) -> Option<Supi> {
        let Supi::Imsi(imsi) = supi else {
            return None;
        };
        let other = if let Some(msin) = imsi.msin(self.network) {
            Imsi::new(self.network, self.subscriber(self.network, msin))
        } else {
            // Nobody can tell whether the network code has two or three digits.
            let digits = imsi.digits().enumerate();
            Imsi::from_digits(digits.map(|(place, digit)| if place < 5 { digit } else { 0 }))
        };
        other.map(Supi::Imsi).ok()
    }

    fn suci(&mut self, suci: Suci) -> Option<Suci> {
        let SchemeOutput::Null(msin) = suci.output() else {
            return Some(suci);
        };
        let output = SchemeOutput::Null(self.subscriber(suci.home(), *msin));
        Suci::new(suci.home(), suci.routing_indicator(), output).ok()
    }

    /// Replaces every identity in a text in JSON. In all types of this program, it is a string of
    /// its own.
    pub(crate) fn replace_in(&mut self, json: &str) -> String {
        let mut copy = String::with_capacity(json.len());
        let mut rest = json;
        while let Some((before, after)) = rest.split_once('"') {
            copy.push_str(before);
            copy.push('"');
            rest = after;
            let end = rest.find(['"', '\\']).unwrap_or(rest.len());
            let text = &rest[..end];
            if let Ok(supi) = text.parse::<Supi>() {
                let other = self.supi(supi).map(|supi| supi.to_string());
                copy.push_str(other.as_deref().unwrap_or("imsi-?"));
                rest = &rest[end..];
            } else if let Ok(suci) = text.parse::<Suci>() {
                let other = self.suci(suci).map(|suci| suci.to_string());
                copy.push_str(other.as_deref().unwrap_or("suci-?"));
                rest = &rest[end..];
            }
        }
        copy.push_str(rest);
        copy
    }
}

fn number(msin: Msin) -> u64 {
    msin.digits()
        .fold(0, |number, digit| number * 10 + u64::from(digit))
}

fn free_from(first: u64, taken: &BTreeSet<u64>) -> u64 {
    let mut numbers = first..;
    let free = numbers.find(|number| !taken.contains(number));
    free.expect("there are more numbers than subscribers")
}

/// The number with zeros in front. If it has more digits, all are zero.
fn with_length(number: u64, length: usize) -> Msin {
    let text = format!("{number:0length$}");
    let text = if text.len() == length {
        text
    } else {
        "0".repeat(length)
    };
    text.parse().expect("another subscriber had this length")
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::traffic::{IpPacket, TunnelDatagram};
    use rusty_core_types::Teid;

    use super::*;

    fn names(subscribers: &[&str]) -> Names {
        let subscribers = subscribers.iter().map(|supi| supi.parse().unwrap());
        Names::new("999-70".parse().unwrap(), subscribers)
    }

    #[test]
    fn subscribers_get_numbers_in_the_order_in_which_they_appear() {
        let mut names = names(&[
            "imsi-999700000000000",
            "imsi-999700000000001",
            "imsi-999700000000003",
            // A short one.
            "imsi-9997077",
        ]);
        for (text, expected) in [
            (r#""imsi-999700000000003""#, r#""imsi-999700000000004""#),
            (
                r#"{"imsi-999700000000001":["imsi-999700000000003"]}"#,
                r#"{"imsi-999700000000005":["imsi-999700000000004"]}"#,
            ),
            (r#""imsi-9997077""#, r#""imsi-9997006""#),
            // The same subscriber as the first one.
            (
                r#""suci-0-999-70-12-0-0-0000000003""#,
                r#""suci-0-999-70-12-0-0-0000000004""#,
            ),
        ] {
            assert_eq!(names.replace_in(text), expected);
        }
    }

    #[test]
    fn strangers_share_one_identity_and_take_no_memory() {
        let mut names = names(&["imsi-999700000000000"]);
        for number in 1..100 {
            let text = format!("[\"imsi-9997000000{number:05}\"]");
            assert_eq!(names.replace_in(&text), r#"["imsi-999700000000001"]"#);
        }
        assert!(names.given.is_empty());
        for (text, expected) in [
            // Of another network.
            (r#""imsi-001010000000007""#, r#""imsi-001010000000000""#),
            (
                r#""suci-0-001-01-0-0-0-0000000007""#,
                r#""suci-0-001-01-0-0-0-0000000001""#,
            ),
            // The digits of a subscriber, but not its network.
            (
                r#""suci-0-999-700-0-0-0-000000000""#,
                r#""suci-0-999-700-0-0-0-000000001""#,
            ),
        ] {
            assert_eq!(names.replace_in(text), expected);
        }
    }

    #[test]
    fn only_the_user_packet_in_a_tunnel_becomes_zero() {
        let packet = |message| {
            let packet = gtpu::Packet {
                teid: Teid(u32::from(matches!(message, gtpu::Message::Data(_)))),
                sequence: Some(7),
                container: None,
                message,
            };
            packet.encode().unwrap()
        };
        let mut octets = packet(gtpu::Message::Data(&[1, 2, 3]));
        hide_in_tunnel(&mut octets);
        assert_eq!(octets, packet(gtpu::Message::Data(&[0; 3])));

        let request = packet(gtpu::Message::EchoRequest);
        let mut octets = request.clone();
        hide_in_tunnel(&mut octets);
        assert_eq!(octets, request);
        // Not GTP-U.
        let mut octets = vec![1, 2, 3];
        hide_in_tunnel(&mut octets);
        assert_eq!(octets, [0; 3]);
    }

    #[test]
    fn user_packets_are_hidden_wherever_they_go() {
        let mut privacy = Privacy {
            names: None,
            hides_packets: true,
        };
        let datagram = || TunnelDatagram::new(vec![0xFF; 3]);
        let packet = IpPacket {
            octets: vec![0xFF; 3],
            stands_for: None,
        };
        for message in [
            Message::N3(datagram()),
            Message::XnU(datagram()),
            Message::N6(packet),
        ] {
            let hidden = match privacy.apply(message) {
                Message::N3(datagram) | Message::XnU(datagram) => datagram.octets,
                Message::N6(packet) => packet.octets,
                other => panic!("{other:?}"),
            };
            assert_eq!(hidden, [0; 3]);
        }
    }

    #[test]
    fn a_number_that_does_not_fit_becomes_zeros() {
        let msin = with_length(100, 2);
        assert_eq!(msin.to_string(), "00");
    }

    #[test]
    fn other_text_stays() {
        let mut names = names(&["imsi-999700000000001"]);
        for text in [
            r#"{"name":"a \"imsi- gNB\\","number":1,"empty":""}"#,
            r#"["suci-0-999-70-0-1-1-AABBCC","5g-guti-9997001004100000001","imsi-"]"#,
            "null",
            "",
        ] {
            assert_eq!(names.replace_in(text), text);
        }
    }
}
