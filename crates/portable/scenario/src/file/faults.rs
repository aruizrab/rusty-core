//! The section `faults` as written.

use std::time::Duration;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::{Location, Spanned};

use super::{File, Percent, Problems, Time, Word, present, without_default};
use crate::{
    Fault, FaultInterface, FaultKind, MessageEffect, MessageFault, Name,
    faults::{DATA_NETWORK, FUNCTIONS, NSSF, PCF, TIMELINE},
};

/// Something that goes wrong on purpose.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct FaultFile {
    /// Virtual time at which it happens, or from which on it strikes messages.
    #[schemars(with = "Time")]
    at: Spanned<Time>,
    /// What goes wrong.
    #[serde(rename = "do")]
    #[schemars(with = "FaultWord")]
    kind: Spanned<Word<FaultWord>>,
    /// The node of `restart`: `amf`, `ausf`, `udm`, `smf`, `upf`, `nssf`, `pcf` or a gNB. The
    /// gNB of `disconnect`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    node: Option<Spanned<Name>>,
    /// The interface whose messages it strikes. Every fault in messages needs it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "FaultInterface", transform = without_default)]
    interface: Option<Spanned<Word<FaultInterface>>>,
    /// Only messages that this node sends: a gNB, a phone, `amf`, `ausf`, `udm`, `smf`, `upf`,
    /// `nssf`, `pcf` or `internet`. Any if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    from: Option<Spanned<Name>>,
    /// Only messages to this node. Any if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    to: Option<Spanned<Name>>,
    /// How long it strikes messages. Until the end of the run if absent.
    #[serde(default, rename = "for", deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    lasts: Option<Spanned<Time>>,
    /// The chance of each message, such as "10%". More than zero.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Percent", extend("default" = "100%"))]
    chance: Option<Spanned<Percent>>,
    /// How many messages it lets pass that it would strike otherwise, before it strikes the
    /// first. None if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = 1), transform = without_default)]
    skip: Option<Spanned<u32>>,
    /// The most messages that it strikes. All if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = 1), transform = without_default)]
    count: Option<Spanned<u32>>,
    /// How much later the message of `delay` or the copy of `duplicate` arrives. `delay` needs
    /// it. Without it, the copy arrives right after the original.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    by: Option<Spanned<Time>>,
}

/// What a fault does.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "Fault")]
enum FaultWord {
    /// Messages do not arrive.
    Drop,
    /// Messages arrive later. Others can overtake them.
    Delay,
    /// A random part of each message is different when it arrives.
    Change,
    /// Messages arrive twice.
    Duplicate,
    /// A core function or gNB loses its state and starts again at once.
    Restart,
    /// The N2 association of a gNB is lost.
    Disconnect,
}

/// The kinds of nodes, as far as interfaces tell them apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Phone,
    Gnb,
    /// By its name.
    Other(&'static str),
}

/// Between which nodes an interface is. On the SBI, everyone talks to everyone.
fn ends(interface: FaultInterface) -> &'static [Kind] {
    use Kind::{Gnb, Other, Phone};
    match interface {
        FaultInterface::Radio => &[Phone, Gnb],
        FaultInterface::N2 => &[Gnb, Other("amf")],
        FaultInterface::N3 => &[Gnb, Other("upf")],
        FaultInterface::Xn => &[Gnb],
        FaultInterface::N4 => &[Other("smf"), Other("upf")],
        FaultInterface::N6 => &[Other("upf"), Other(DATA_NETWORK)],
        FaultInterface::Sbi => &[
            Other("amf"),
            Other("ausf"),
            Other("udm"),
            Other("smf"),
            Other(NSSF),
            Other(PCF),
        ],
    }
}

impl FaultFile {
    fn is_about_messages(&self) -> bool {
        !matches!(
            self.kind.value.0,
            FaultWord::Restart | FaultWord::Disconnect
        )
    }

    /// Reports the keys that are missing or mean nothing in this fault.
    fn check_keys(&self, problems: &mut Problems) {
        let word = self.kind.value.0;
        let on_messages = self.is_about_messages();
        let delays = matches!(word, FaultWord::Delay | FaultWord::Duplicate);
        let messages = "`drop`, `delay`, `change` and `duplicate`";
        let interface = self.interface.as_ref().map(|found| found.referenced);
        let by = self.by.as_ref().map(|found| found.referenced);
        for (key, found, allowed, only) in [
            (
                "node",
                place(self.node.as_ref()),
                !on_messages,
                "`restart` and `disconnect`",
            ),
            ("interface", interface, on_messages, messages),
            ("from", place(self.from.as_ref()), on_messages, messages),
            ("to", place(self.to.as_ref()), on_messages, messages),
            ("for", place(self.lasts.as_ref()), on_messages, messages),
            ("chance", place(self.chance.as_ref()), on_messages, messages),
            ("skip", place(self.skip.as_ref()), on_messages, messages),
            ("count", place(self.count.as_ref()), on_messages, messages),
            ("by", by, delays, "`delay` and `duplicate`"),
        ] {
            if let Some(at) = found
                && !allowed
            {
                problems.add(at, format!("`{key}` only belongs to {only}"));
            }
        }
        for (key, found, needed) in [
            ("interface", interface, on_messages),
            ("node", place(self.node.as_ref()), !on_messages),
            ("by", by, word == FaultWord::Delay),
        ] {
            if needed && found.is_none() {
                let at = self.kind.referenced;
                problems.add(at, format!("this fault needs the key `{key}`"));
            }
        }
    }

    /// Reports numbers with which the fault, or the key itself, would never do anything.
    fn check_numbers(&self, problems: &mut Problems) {
        if let Some(skip) = self.skip.as_ref().filter(|skip| skip.value == 0) {
            let message = "`skip` has to be more than zero. Leave it out to let none pass";
            problems.add(skip.referenced, message.to_owned());
        }
        let zeros = [
            (
                "for",
                self.lasts
                    .as_ref()
                    .map(|t| (t.value.0.is_zero(), t.referenced)),
            ),
            (
                "chance",
                self.chance.as_ref().map(|c| (c.value.0 == 0, c.referenced)),
            ),
            (
                "count",
                self.count.as_ref().map(|c| (c.value == 0, c.referenced)),
            ),
            (
                "by",
                (self.by.as_ref())
                    .filter(|_| self.kind.value.0 == FaultWord::Delay)
                    .map(|t| (t.value.0.is_zero(), t.referenced)),
            ),
        ];
        for (key, found) in zeros {
            if let Some((true, at)) = found {
                let message = format!("`{key}` has to be more than zero, or nothing happens");
                problems.add(at, message);
            }
        }
    }

    pub(super) const fn at_mut(&mut self) -> &mut Spanned<Time> {
        &mut self.at
    }

    /// `None` if a key is missing, which has been reported then.
    pub(super) fn into_fault(self, stop: Duration) -> Option<Fault> {
        let at = self.at.value.0;
        let by = self.by.map(|by| by.value.0);
        let effect = match self.kind.value.0 {
            FaultWord::Drop => MessageEffect::Drop,
            FaultWord::Delay => MessageEffect::Delay(by?),
            FaultWord::Change => MessageEffect::Change,
            FaultWord::Duplicate => MessageEffect::Duplicate(by.unwrap_or_default()),
            FaultWord::Restart => {
                let kind = FaultKind::Restart(self.node?.value);
                return Some(Fault { at, kind });
            }
            FaultWord::Disconnect => {
                let kind = FaultKind::Disconnect(self.node?.value);
                return Some(Fault { at, kind });
            }
        };
        let lasts = self.lasts.map(|lasts| lasts.value.0);
        let until = lasts.map_or(stop, |lasts| at.saturating_add(lasts).min(stop));
        let kind = FaultKind::Messages(MessageFault {
            effect,
            interface: self.interface?.value.0,
            from: self.from.map(|name| name.value),
            to: self.to.map(|name| name.value),
            until,
            chance: self.chance.map_or(100, |chance| chance.value.0),
            skip: self.skip.map(|skip| skip.value),
            count: self.count.map(|count| count.value),
        });
        Some(Fault { at, kind })
    }
}

fn place<T>(found: Option<&Spanned<T>>) -> Option<Location> {
    found.map(|found| found.referenced)
}

impl File {
    pub(super) fn check_faults(&self, problems: &mut Problems) {
        for fault in self.faults.values() {
            if fault.at.value.0 >= self.stop.at.0 {
                problems.add(
                    fault.at.referenced,
                    "this fault never happens, because the run stops first".to_owned(),
                );
            }
            fault.check_keys(problems);
            fault.check_numbers(problems);
            if fault.is_about_messages() {
                self.check_ends(fault, problems);
            } else if let Some(node) = &fault.node {
                self.check_node(fault.kind.value.0, node, problems);
            }
        }
    }

    fn check_node(&self, word: FaultWord, node: &Spanned<Name>, problems: &mut Problems) {
        let name = &node.value;
        let is_gnb = self.gnbs.contains_key(name);
        let message = match word {
            FaultWord::Disconnect if !is_gnb => super::no_gnb(name),
            FaultWord::Restart if !is_gnb && !self.has_function(name) => {
                format!("{name} is no gNB or core function, so it cannot restart")
            }
            _ => return,
        };
        problems.add(node.referenced, message);
    }

    /// Reports senders and receivers that no message of the interface has.
    fn check_ends(&self, fault: &FaultFile, problems: &mut Problems) {
        let Some(interface) = &fault.interface else {
            return;
        };
        let interface = interface.value.0;
        if interface == FaultInterface::Sbi && fault.kind.value.0 == FaultWord::Change {
            let at = fault.kind.referenced;
            let message = "messages on `sbi` have no octets that could change yet".to_owned();
            problems.add(at, message);
        }
        if interface == FaultInterface::Xn && self.radio.is_none() {
            let message = "`xn` needs the section `radio`, because only moving phones need it";
            problems.add(fault.kind.referenced, message.to_owned());
        }
        let mut found = Vec::new();
        for name in fault.from.iter().chain(&fault.to) {
            let Some(kind) = self.kind_of(&name.value) else {
                let message = format!("there is no node named {}", name.value);
                problems.add(name.referenced, message);
                continue;
            };
            if ends(interface).contains(&kind) {
                found.push((name.referenced, kind));
            } else {
                let message = format!("{} is not on this interface", name.value);
                problems.add(name.referenced, message);
            }
        }
        // On Xn, both are gNBs.
        let is_one_gnb =
            matches!((&fault.from, &fault.to), (Some(from), Some(to)) if from.value == to.value);
        if let [(_, from), (at, to)] = found[..]
            && from == to
            && (interface != FaultInterface::Xn || is_one_gnb)
        {
            let message = "no message goes from such a node to another one here".to_owned();
            problems.add(at, message);
        }
    }

    /// Whether a gNB, function or anything else that is no phone has this name.
    pub(super) fn has_node(&self, name: &Name) -> bool {
        let mut others = self.functions().chain([DATA_NETWORK, TIMELINE]);
        self.gnbs.contains_key(name) || others.any(|other| other == name.as_str())
    }

    fn has_function(&self, name: &Name) -> bool {
        self.functions().any(|function| function == name.as_str())
    }

    /// The names of the functions in this run.
    fn functions(&self) -> impl Iterator<Item = &'static str> {
        let nssf = self.network.nssf.as_ref().map(|_| NSSF);
        let pcf = self.network.pcf.as_ref().map(|_| PCF);
        FUNCTIONS.into_iter().chain(nssf).chain(pcf)
    }

    fn kind_of(&self, name: &Name) -> Option<Kind> {
        if self.gnbs.contains_key(name) {
            return Some(Kind::Gnb);
        }
        if self.phones.contains_key(name) || self.group_of(name).is_some() {
            return Some(Kind::Phone);
        }
        let mut others = self.functions().chain([DATA_NETWORK]);
        others
            .find(|other| *other == name.as_str())
            .map(Kind::Other)
    }
}
