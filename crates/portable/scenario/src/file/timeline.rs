//! The section `timeline` as written.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use rusty_core_types::{Dnn, PduSessionId, Snssai, Tac};
use schemars::JsonSchema;
use serde::de::value::MapAccessDeserializer;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_saphyr::{Location, Spanned};

use super::order::{self, Planned, Timed};
use super::start::{SpanFile, WhenFile, Window};
use super::values::{FiveQiNumber, Rate, TacText};
use super::{
    DEFAULT_SESSION, DnnText, File, Percent, Problems, SliceText, Time, Word, no_gnb, present,
    without_default,
};
use crate::{
    Action, FaultInterface, MessageEffect, MessageFault, Misbehavior, MisbehaviorKind, Name,
    OpenSession, PolicyChange, SessionType, Spread, Step, What, Who, Withdrawal,
    events::Kind,
    faults::{DATA_NETWORK, FUNCTIONS, NSSF, PCF},
};

/// The time between two messages of a phone that misbehaves only once does not matter.
const ONLY_ONCE: Duration = Duration::from_millis(100);

/// Something that happens.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct StepFile {
    /// It begins at this time since the start of the run, such as "250ms", or at a random one in a
    /// range.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "SpanFile", transform = without_default)]
    pub(super) at: Option<Spanned<SpanFile>>,
    /// It begins when this other step is over: all of the time that the file gives that one has
    /// passed.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    pub(super) after: Option<Spanned<Name>>,
    /// It begins when this other step begins.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    pub(super) with: Option<Spanned<Name>>,
    /// Everybody who did this other step does this one too, each when their own part of that is
    /// over.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    pub(super) each_after: Option<Spanned<Name>>,
    /// It begins when this happens. It looks from the start of the run, or from when `at`, `after`
    /// or `with` says.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "WhenFile", transform = without_default)]
    pub(super) when: Option<Spanned<WhenFile>>,
    /// It begins this much later than the other keys say, or a random time in a range.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "SpanFile", transform = without_default)]
    pub(super) wait: Option<Spanned<SpanFile>>,
    /// How long it waits for what `when` says. Until the end of the run if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    pub(super) within: Option<Spanned<Time>>,
    /// Whether it is fine if it never begins, because what it waits for does not happen.
    #[serde(default)]
    pub(super) optional: bool,
    /// Who does it, or to whom it happens: a phone, a group of phones, a gNB or a core function
    /// by its name, or for `drop`, `delay`, `change` and `duplicate` a link.
    #[schemars(with = "WhoFile")]
    who: Spanned<WhoFile>,
    /// What happens.
    #[serde(rename = "do")]
    #[schemars(with = "ActionWord")]
    pub(super) action: Spanned<Word<ActionWord>>,
    /// After how long it is undone: messages are safe again, a slice comes back, or a policy
    /// ends. It can be a range. Until the end of the run if absent.
    #[serde(default, rename = "for", deserialize_with = "present")]
    #[schemars(with = "SpanFile", transform = without_default)]
    pub(super) lasts: Option<Spanned<SpanFile>>,
    /// Whether it counts as a fault, so that the recording marks what follows from it. If absent,
    /// that depends on what it does.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool", transform = without_default)]
    fault: Option<bool>,
    /// The phones of a group do it one after the other, in the order of their numbers, with this
    /// time in between.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    gap: Option<Spanned<Time>>,
    /// Each phone does it at a random time of its own before this much has passed.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    over: Option<Spanned<Time>>,
    /// A phone that misbehaves does so again and again, with this time in between.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    every: Option<Spanned<Time>>,
    /// How often it does so. Until the end of the run if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = 1), transform = without_default)]
    times: Option<Spanned<u32>>,
    /// Number of the data session that `open_session`, `close_session`,
    /// `network_close_session` or `ping` is about. 1 if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u8", range(min = 1, max = 15), extend("default" = DEFAULT_SESSION.get()))]
    session: Option<Spanned<PduSessionId>>,
    /// What the session of `open_session` should carry. `ipv4` if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "SessionType", extend("default" = SessionType::default()))]
    session_type: Option<Spanned<Word<SessionType>>>,
    /// Name of the data network that `open_session` asks for, such as "internet". The
    /// core chooses if it is absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "DnnText", transform = without_default)]
    dnn: Option<Spanned<Dnn>>,
    /// The chance of each message on the link, such as "10%". More than zero.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Percent", extend("default" = "100%"))]
    chance: Option<Spanned<Percent>>,
    /// How many messages pass that would be struck otherwise, before the first one is. None if
    /// absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = 1), transform = without_default)]
    skip: Option<Spanned<u32>>,
    /// The most messages that are struck. All if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = 1), transform = without_default)]
    count: Option<Spanned<u32>>,
    /// How much later the message of `delay` or the copy of `duplicate` arrives. `delay` needs
    /// it. Without it, the copy arrives right after the original.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    by: Option<Spanned<Time>>,
    /// The slice of `withdraw_slice` or `change_policy`, one of the network.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "SliceText", transform = without_default)]
    slice: Option<Spanned<Snssai>>,
    /// The tracking areas where `withdraw_slice` takes the slice away. Everywhere if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Vec<TacText>",
        length(min = 1),
        extend("uniqueItems" = true),
        transform = without_default
    )]
    tracking_areas: Option<Spanned<Vec<Spanned<Tac>>>>,
    /// The most that a data session may send after `change_policy`. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Rate", transform = without_default)]
    uplink: Option<Spanned<Rate>>,
    /// The most that a data session may receive after `change_policy`. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Rate", transform = without_default)]
    downlink: Option<Spanned<Rate>>,
    /// The number that says how `change_policy` lets traffic be treated (5QI). As before if
    /// absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "FiveQiNumber", transform = without_default)]
    five_qi: Option<Spanned<FiveQiNumber>>,
}

/// Who does a step.
#[derive(JsonSchema)]
#[schemars(untagged, rename = "Who")]
enum WhoFile {
    /// A name.
    Named(Name),
    /// All messages between some nodes.
    Link(Link),
}

/// Messages on one interface.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Link {
    /// The interface that they are on.
    #[schemars(with = "FaultInterface")]
    interface: Spanned<Word<FaultInterface>>,
    /// Only messages that this node sends: a gNB, a phone, `amf`, `ausf`, `udm`, `smf`, `upf`,
    /// `nssf`, `pcf` or `internet`. Any if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    from: Option<Spanned<Name>>,
    /// Only messages to this node. Any if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    to: Option<Spanned<Name>>,
}

/// An untagged enum of Serde would lose the places of what is in it.
impl<'de> Deserialize<'de> for WhoFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NameOrLink;

        impl<'de> Visitor<'de> for NameOrLink {
            type Value = WhoFile;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a name in text, or a link such as {interface: n2, to: amf}")
            }

            fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<WhoFile, E> {
                Name::try_from(name.to_owned())
                    .map(WhoFile::Named)
                    .map_err(E::custom)
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<WhoFile, A::Error> {
                Link::deserialize(MapAccessDeserializer::new(map)).map(WhoFile::Link)
            }
        }

        deserializer.deserialize_any(NameOrLink)
    }
}

/// What a step does.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "Action")]
pub(super) enum ActionWord {
    /// The phone starts an initial registration (TS 23.502 §4.2.2.2).
    Register,
    /// The phone deregisters and stays on (TS 24.501 §5.5.2.2).
    Deregister,
    /// The phone deregisters because it is being switched off, so it does not
    /// wait for an answer (TS 24.501 §5.5.2.2).
    SwitchOff,
    /// The network deregisters the phone (TS 24.501 §5.5.2.3).
    NetworkDeregister,
    /// The phone asks for a data session (TS 24.501 §6.4.1).
    OpenSession,
    /// The phone asks to release a data session (TS 24.501 §6.4.3).
    CloseSession,
    /// The network releases a data session (TS 24.501 §6.3.3).
    NetworkCloseSession,
    /// The phone sends one ping to a host in the data network of a session.
    Ping,
    /// The phone misbehaves: it sends again what it sent before.
    Replay,
    /// The phone misbehaves: it asks to be registered, each time on a new connection, and never
    /// answers.
    Flood,
    /// The phone misbehaves: it sends damaged and random messages, also with valid protection.
    Malformed,
    /// The phone misbehaves: it protects messages with keys that the core does not have.
    WrongKeys,
    /// Messages on the link do not arrive.
    Drop,
    /// Messages on the link arrive later. Others can overtake them.
    Delay,
    /// A random part of each message on the link is different when it arrives.
    Change,
    /// Messages on the link arrive twice.
    Duplicate,
    /// The core function or gNB loses its state and starts again at once.
    Restart,
    /// The N2 association of the gNB is lost.
    Disconnect,
    /// The NSSF says that a slice is not there.
    WithdrawSlice,
    /// The PCF lets the data sessions of a slice do more or less, or treats them in another way.
    /// Needs at least one of `uplink`, `downlink` and `five_qi`.
    ChangePolicy,
}

/// Whom a word is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum For {
    Phones,
    Links,
    Nodes,
    Gnbs,
    Function(&'static str),
}

impl ActionWord {
    const fn is_for(self) -> For {
        match self {
            Self::Register
            | Self::Deregister
            | Self::SwitchOff
            | Self::NetworkDeregister
            | Self::OpenSession
            | Self::CloseSession
            | Self::NetworkCloseSession
            | Self::Ping
            | Self::Replay
            | Self::Flood
            | Self::Malformed
            | Self::WrongKeys => For::Phones,
            Self::Drop | Self::Delay | Self::Change | Self::Duplicate => For::Links,
            Self::Restart => For::Nodes,
            Self::Disconnect => For::Gnbs,
            Self::WithdrawSlice => For::Function(NSSF),
            Self::ChangePolicy => For::Function(PCF),
        }
    }

    const fn misbehavior(self) -> Option<MisbehaviorKind> {
        Some(match self {
            Self::Replay => MisbehaviorKind::Replay,
            Self::Flood => MisbehaviorKind::Flood,
            Self::Malformed => MisbehaviorKind::Malformed,
            Self::WrongKeys => MisbehaviorKind::WrongKeys,
            _ => return None,
        })
    }

    /// Whether it is a fault if the step does not say it.
    const fn is_fault(self) -> bool {
        self.misbehavior().is_some() || matches!(self.is_for(), For::Links | For::Nodes | For::Gnbs)
    }

    /// Whether `for` can undo it.
    const fn can_end(self) -> bool {
        matches!(self.is_for(), For::Links | For::Function(_))
    }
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

fn place<T>(found: Option<&Spanned<T>>) -> Option<Location> {
    found.map(|found| found.referenced)
}

fn time(found: Option<&Spanned<Time>>) -> Option<Duration> {
    found.map(|time| time.value.0)
}

impl StepFile {
    pub(super) fn word(&self) -> ActionWord {
        self.action.value.0
    }

    /// The phone or group that does it, if it is for them.
    pub(super) fn phones(&self) -> Option<&Name> {
        match &self.who.value {
            WhoFile::Named(name) if self.word().is_for() == For::Phones => Some(name),
            _ => None,
        }
    }

    /// Whether somebody can do both this step and the other one.
    pub(super) fn can_share_members(&self, other: &Self) -> bool {
        let (WhoFile::Named(one), WhoFile::Named(two)) = (&self.who.value, &other.who.value) else {
            return false;
        };
        let has = |group: &Name, member: &Name| {
            member
                .as_phone_of_group()
                .is_some_and(|(of, _)| of == *group)
        };
        one == two || has(one, two) || has(two, one)
    }

    pub(super) fn session(&self) -> PduSessionId {
        let written = self.session.as_ref().map(|session| session.value);
        written.unwrap_or(DEFAULT_SESSION)
    }

    pub(super) fn spread(&self) -> Spread {
        let gap = time(self.gap.as_ref()).map(Spread::Gap);
        let over = time(self.over.as_ref()).map(Spread::Over);
        gap.or(over).unwrap_or_default()
    }

    /// Whether it does everything at the moment when it begins.
    pub(super) fn is_together(&self) -> bool {
        self.spread() == Spread::Together && self.every.is_none()
    }

    /// Whether it strikes messages, or restarts or disconnects a node.
    pub(super) fn interferes(&self) -> bool {
        matches!(self.word().is_for(), For::Links | For::Nodes | For::Gnbs)
    }

    /// Whether it goes on until the run ends, so that it is never over.
    pub(super) const fn goes_on(&self) -> bool {
        self.every.is_some() && self.times.is_none()
    }

    /// How much later than the first round the last one begins, if there is a last one.
    pub(super) fn rounds(&self) -> Duration {
        let every = time(self.every.as_ref()).unwrap_or_default();
        let times = self.times.as_ref().map_or(1, |times| times.value);
        every.saturating_mul(times.saturating_sub(1))
    }

    /// Reports the keys that mean nothing in this step or are missing.
    fn check_keys(&self, problems: &mut Problems) {
        let word = self.word();
        let opens = word == ActionWord::OpenSession;
        let uses = matches!(
            word,
            ActionWord::CloseSession | ActionWord::NetworkCloseSession | ActionWord::Ping
        );
        let phones = word.is_for() == For::Phones;
        let links = word.is_for() == For::Links;
        let misbehaves = word.misbehavior().is_some();
        let withdraws = word == ActionWord::WithdrawSlice;
        let changes = word == ActionWord::ChangePolicy;
        let of_phones = "what phones do";
        let of_links = "`drop`, `delay`, `change` and `duplicate`";
        let misbehaviors = "`replay`, `flood`, `malformed` and `wrong_keys`";
        let of_sessions = "`open_session`, `close_session`, `network_close_session` and `ping`";
        let ending = "`drop`, `delay`, `change`, `duplicate`, `withdraw_slice` and `change_policy`";
        let slices = "`withdraw_slice` and `change_policy`";
        for (key, found, allowed, only) in [
            ("for", place(self.lasts.as_ref()), word.can_end(), ending),
            ("gap", place(self.gap.as_ref()), phones, of_phones),
            ("over", place(self.over.as_ref()), phones, of_phones),
            (
                "every",
                place(self.every.as_ref()),
                misbehaves,
                misbehaviors,
            ),
            (
                "times",
                place(self.times.as_ref()),
                misbehaves,
                misbehaviors,
            ),
            (
                "session",
                place(self.session.as_ref()),
                opens || uses,
                of_sessions,
            ),
            (
                "session_type",
                place(self.session_type.as_ref()),
                opens,
                "`open_session`",
            ),
            ("dnn", place(self.dnn.as_ref()), opens, "`open_session`"),
            ("chance", place(self.chance.as_ref()), links, of_links),
            ("skip", place(self.skip.as_ref()), links, of_links),
            ("count", place(self.count.as_ref()), links, of_links),
            (
                "by",
                place(self.by.as_ref()),
                matches!(word, ActionWord::Delay | ActionWord::Duplicate),
                "`delay` and `duplicate`",
            ),
            (
                "slice",
                place(self.slice.as_ref()),
                withdraws || changes,
                slices,
            ),
            (
                "tracking_areas",
                place(self.tracking_areas.as_ref()),
                withdraws,
                "`withdraw_slice`",
            ),
            (
                "uplink",
                place(self.uplink.as_ref()),
                changes,
                "`change_policy`",
            ),
            (
                "downlink",
                place(self.downlink.as_ref()),
                changes,
                "`change_policy`",
            ),
            (
                "five_qi",
                place(self.five_qi.as_ref()),
                changes,
                "`change_policy`",
            ),
        ] {
            if let Some(at) = found
                && !allowed
            {
                problems.add(at, format!("`{key}` only belongs to {only}"));
            }
        }
        self.check_combinations(problems);
    }

    /// Reports keys that need another one, or exclude it.
    fn check_combinations(&self, problems: &mut Problems) {
        let word = self.word();
        let changes = word == ActionWord::ChangePolicy;
        let at = self.action.referenced;
        if word == ActionWord::Delay && self.by.is_none() {
            problems.add(at, "this step needs the key `by`".to_owned());
        }
        if (changes || word == ActionWord::WithdrawSlice) && self.slice.is_none() {
            problems.add(at, "this step needs the key `slice`".to_owned());
        }
        if changes && self.uplink.is_none() && self.downlink.is_none() && self.five_qi.is_none() {
            let message = "this changes nothing, so add `uplink`, `downlink` or `five_qi`";
            problems.add(at, message.to_owned());
        }
        if word.misbehavior().is_some()
            && self.every.is_none()
            && let Some(times) = &self.times
        {
            let message = "`times` needs the key `every`, the time from one to the next";
            problems.add(times.referenced, message.to_owned());
        }
        if let (Some(gap), Some(_)) = (&self.gap, &self.over) {
            let message = "`gap` and `over` exclude each other".to_owned();
            problems.add(gap.referenced, message);
        }
    }

    /// Reports numbers with which the step, or the key itself, would never do anything.
    fn check_numbers(&self, problems: &mut Problems) {
        if let Some(lasts) = self.lasts.as_ref()
            && lasts.value.span().from.is_zero()
        {
            let message = "`for` has to be more than zero".to_owned();
            problems.add(lasts.referenced, message);
        }
        for (key, found) in [
            ("gap", &self.gap),
            ("over", &self.over),
            ("every", &self.every),
        ] {
            if let Some(found) = found.as_ref().filter(|found| found.value.0.is_zero()) {
                let message = format!("`{key}` has to be more than zero");
                problems.add(found.referenced, message);
            }
        }
        if self.word() == ActionWord::Delay
            && let Some(by) = self.by.as_ref().filter(|by| by.value.0.is_zero())
        {
            let message = "`by` has to be more than zero, or nothing happens".to_owned();
            problems.add(by.referenced, message);
        }
        if let Some(chance) = self.chance.as_ref().filter(|chance| chance.value.0 == 0) {
            let message = "`chance` has to be more than zero, or nothing happens".to_owned();
            problems.add(chance.referenced, message);
        }
        for (key, found) in [
            ("times", &self.times),
            ("count", &self.count),
            ("skip", &self.skip),
        ] {
            if let Some(found) = found.as_ref().filter(|found| found.value == 0) {
                let message = if key == "skip" {
                    "`skip` has to be more than zero. Leave it out to let none pass".to_owned()
                } else {
                    format!("`{key}` has to be more than zero, or nothing happens")
                };
                problems.add(found.referenced, message);
            }
        }
    }

    /// Reports times with which not all of `count` phones do it during the run, or not in turns.
    fn check_spread(
        &self,
        count: u32,
        window: Option<Window>,
        stop: Duration,
        problems: &mut Problems,
    ) {
        let longest = self.spread().longest(count);
        if let Some(window) = window
            && window.last < stop
            && window.last.saturating_add(longest) >= stop
        {
            let message = if window.is_certain() {
                "the run stops before all of these phones have done this"
            } else {
                "the run can stop before all of these phones have done this"
            };
            problems.add(self.start_place(), message.to_owned());
        }
        let repeats = self.times.as_ref().is_none_or(|times| times.value > 1);
        let (key, whole) = match self.spread() {
            Spread::Together => return,
            Spread::Gap(_) => ("the whole queue of `gap`", longest),
            Spread::Over(time) => ("`over`", time),
        };
        if let Some(every) = self.every.as_ref().filter(|_| repeats)
            && whole > every.value.0
            && !every.value.0.is_zero()
        {
            let message = format!("{key} cannot take longer than `every`, or rounds would overlap");
            problems.add(every.referenced, message);
        }
    }

    fn action(&self) -> Action {
        let misbehave = |how| {
            Action::Misbehave(Misbehavior {
                how,
                times: match (&self.every, &self.times) {
                    (None, _) => Some(1),
                    (Some(_), times) => times.as_ref().map(|times| times.value),
                },
                every: time(self.every.as_ref()).unwrap_or(ONLY_ONCE),
            })
        };
        match self.word() {
            ActionWord::Deregister => Action::Deregister,
            ActionWord::SwitchOff => Action::SwitchOff,
            ActionWord::NetworkDeregister => Action::NetworkDeregister,
            ActionWord::OpenSession => {
                let session_type = self.session_type.as_ref();
                Action::OpenSession(OpenSession {
                    session: self.session(),
                    session_type: session_type
                        .map_or_else(SessionType::default, |found| found.value.0),
                    dnn: self.dnn.as_ref().map(|dnn| dnn.value.clone()),
                })
            }
            ActionWord::CloseSession => Action::CloseSession(self.session()),
            ActionWord::NetworkCloseSession => Action::NetworkCloseSession(self.session()),
            ActionWord::Ping => Action::Ping(self.session()),
            word => word.misbehavior().map_or(Action::Register, misbehave),
        }
    }

    /// `None` if something is missing or does not fit, which has been reported then.
    pub(super) fn into_step(self) -> Option<Step> {
        let word = self.word();
        let by = time(self.by.as_ref());
        let named = match &self.who.value {
            WhoFile::Named(name) => Some(name.clone()),
            WhoFile::Link(_) => None,
        };
        let effect = match word {
            ActionWord::Drop => Some(MessageEffect::Drop),
            ActionWord::Delay => Some(MessageEffect::Delay(by?)),
            ActionWord::Change => Some(MessageEffect::Change),
            ActionWord::Duplicate => Some(MessageEffect::Duplicate(by.unwrap_or_default())),
            _ => None,
        };
        let start = self.start();
        let lasts = self.lasts.as_ref().map(|lasts| lasts.value.span());
        let optional = self.optional;
        let spread = self.spread();
        let fault = self.fault.unwrap_or_else(|| word.is_fault());
        let slice = self.slice.as_ref().map(|slice| slice.value);
        let what = match word.is_for() {
            For::Phones => What::Phones {
                who: Who::all_of(vec![named?]),
                action: self.action(),
            },
            For::Links => {
                let WhoFile::Link(link) = self.who.value else {
                    return None;
                };
                What::Messages(MessageFault {
                    effect: effect?,
                    interface: link.interface.value.0,
                    from: link.from.map(|name| name.value),
                    to: link.to.map(|name| name.value),
                    chance: self.chance.map_or(100, |chance| chance.value.0),
                    skip: self.skip.map(|skip| skip.value),
                    count: self.count.map(|count| count.value),
                })
            }
            For::Nodes => What::Restart(Who::all_of(vec![named?])),
            For::Gnbs => What::Disconnect(Who::all_of(vec![named?])),
            For::Function(NSSF) => What::WithdrawSlice(Withdrawal {
                slice: slice?,
                tracking_areas: self.tracking_areas.map(|areas| {
                    let areas = areas.value.into_iter().map(|area| area.value);
                    areas.collect()
                }),
            }),
            For::Function(_) => What::ChangePolicy(PolicyChange {
                slice: slice?,
                uplink: self.uplink.map(|rate| rate.value.0),
                downlink: self.downlink.map(|rate| rate.value.0),
                five_qi: self.five_qi.map(|number| number.value.0),
            }),
        };
        Some(Step {
            start,
            lasts,
            fault,
            optional,
            spread,
            stages: Vec::new(),
            repeat: None,
            what,
        })
    }
}

impl File {
    pub(super) fn check_steps(&self, problems: &mut Problems) {
        self.check_starts(problems);
        let windows = self.windows();
        for (name, step) in &self.timeline {
            let window = windows.get(name).copied();
            if let Some(message) = window.and_then(|window| window.misses(self.stop.at.0)) {
                problems.add(step.start_place(), message.to_owned());
            }
            step.check_keys(problems);
            step.check_numbers(problems);
            self.check_who(step, problems);
            if let Some(slice) = &step.slice {
                self.check_slice(slice, problems);
            }
            self.check_areas(step, problems);
            if let Some(who) = step.phones() {
                let count = self.groups.get(who).map_or(1, |group| group.count.value);
                step.check_spread(count, window, self.stop.at.0, problems);
                if let Some(window) = window {
                    self.check_waits(step, who, (count, window), problems);
                }
            }
        }
        self.check_order(&windows, problems);
    }

    /// Reports phones that would open their data session or send traffic too late.
    fn check_waits(
        &self,
        step: &StepFile,
        who: &Name,
        (count, window): (u32, Window),
        problems: &mut Problems,
    ) {
        let group = self.group_of(who);
        let group = self.groups.get(group.as_ref().unwrap_or(who));
        let wait = group.and_then(|group| Some((group, group.open_session_after.as_ref()?)));
        let Some((group, wait)) = wait.filter(|_| step.word() == ActionWord::Register) else {
            return;
        };
        let last = window.last.saturating_add(step.spread().longest(count));
        if last >= self.stop.at.0 {
            // This has been reported already.
            return;
        }
        let opens = last.saturating_add(wait.value.0);
        let message = if opens >= self.stop.at.0 {
            "the run stops before all of these phones open their data sessions"
        } else if group.sends() && opens >= self.traffic_end() {
            "not all of these phones can send traffic, because that ends one second before the run"
        } else {
            return;
        };
        problems.add(step.start_place(), message.to_owned());
    }

    /// Reports a step for somebody who does not exist or cannot do it.
    fn check_who(&self, step: &StepFile, problems: &mut Problems) {
        let is_for = step.word().is_for();
        let message = match (&step.who.value, is_for) {
            (WhoFile::Link(link), For::Links) => {
                self.check_ends(step, link, problems);
                return;
            }
            (WhoFile::Link(_), _) => "this step is not for a link, so write a name here".to_owned(),
            (WhoFile::Named(_), For::Links) => {
                "this step is for a link, such as `{interface: n2, from: amf, to: gnb-1}`"
                    .to_owned()
            }
            (WhoFile::Named(name), _) => {
                let is_group = self.groups.contains_key(name);
                let kind = self.kind_of(name);
                match (is_for, kind) {
                    (For::Phones, _) if is_group => return,
                    (For::Phones, Some(Kind::Phone))
                    | (For::Nodes | For::Gnbs, Some(Kind::Gnb)) => return,
                    (For::Nodes, Some(Kind::Other(other))) if other != DATA_NETWORK => return,
                    (For::Function(function), Some(Kind::Other(other))) if other == function => {
                        return;
                    }
                    (For::Phones, None) => format!("there is no phone or group named {name}"),
                    (For::Phones, Some(_)) => format!("{name} is no phone or group of phones"),
                    (For::Nodes, _) => {
                        format!("{name} is no gNB or core function, so it cannot restart")
                    }
                    (For::Gnbs, _) => no_gnb(name),
                    (For::Function(function), _) if function != name.as_str() => {
                        format!("only `{function}` can do this")
                    }
                    (For::Function(_) | For::Links, _) => {
                        format!("the network has no {name}, so add `{name}: {{}}` to `network`")
                    }
                }
            }
        };
        problems.add(step.who.referenced, message);
    }

    /// Reports senders and receivers that no message of the interface has.
    fn check_ends(&self, step: &StepFile, link: &Link, problems: &mut Problems) {
        let interface = link.interface.value.0;
        if interface == FaultInterface::Sbi && step.word() == ActionWord::Change {
            let at = step.action.referenced;
            let message = "messages on `sbi` have no octets that could change yet".to_owned();
            problems.add(at, message);
        }
        if interface == FaultInterface::Xn && self.radio.is_none() {
            let message = "`xn` needs the section `radio`, because only moving phones need it";
            problems.add(link.interface.referenced, message.to_owned());
        }
        let mut found = Vec::new();
        for name in link.from.iter().chain(&link.to) {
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
            matches!((&link.from, &link.to), (Some(from), Some(to)) if from.value == to.value);
        if let [(_, from), (at, to)] = found[..]
            && from == to
            && (interface != FaultInterface::Xn || is_one_gnb)
        {
            let message = "no message goes from such a node to another one here".to_owned();
            problems.add(at, message);
        }
    }

    /// The names of the functions in this run.
    pub(super) fn functions(&self) -> impl Iterator<Item = &'static str> {
        let nssf = self.network.nssf.as_ref().map(|_| NSSF);
        let pcf = self.network.pcf.as_ref().map(|_| PCF);
        FUNCTIONS.into_iter().chain(nssf).chain(pcf)
    }

    pub(super) fn kind_of(&self, name: &Name) -> Option<Kind> {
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

    /// The slice has to be one of the network.
    fn check_slice(&self, slice: &Spanned<Snssai>, problems: &mut Problems) {
        let mut slices = self.network.slices.value.iter();
        if !slices.any(|known| known.value == slice.value) {
            let message = format!("the network has no slice {}", slice.value);
            problems.add(slice.referenced, message);
        }
    }

    fn check_areas(&self, step: &StepFile, problems: &mut Problems) {
        let Some(areas) = &step.tracking_areas else {
            return;
        };
        if areas.value.is_empty() {
            let message = "for all areas, leave out the key `tracking_areas`".to_owned();
            problems.add(areas.referenced, message);
        }
        for area in &areas.value {
            let mut gnbs = self.gnbs.values();
            if !gnbs.any(|gnb| gnb.tracking_area.value == area.value) {
                let message = format!("no gNB is in tracking area {}", area.value);
                problems.add(area.referenced, message);
            }
        }
        let each = areas.value.iter();
        problems.repeats(
            each.map(|area| (area.referenced, area.value)).collect(),
            |area, line| format!("tracking area {area} is already on line {line}"),
        );
    }

    /// Reports what a phone cannot do because of its steps before that, such as to leave a
    /// network in which it is not.
    fn check_order(&self, windows: &BTreeMap<&Name, Window>, problems: &mut Problems) {
        let mut by_who = BTreeMap::<&Name, Vec<Timed<'_>>>::new();
        let steps: Vec<_> = self.timeline.iter().collect();
        for (rank, number) in self.in_order().into_iter().enumerate() {
            let (name, step) = steps[number];
            if let Some(who) = step.phones()
                && let Some(window) = windows.get(name).copied()
            {
                by_who.entry(who).or_default().push((rank, step, window));
            }
        }
        // By their place, because a step of a group can be wrong for several who have steps of
        // their own.
        let mut found = BTreeMap::new();
        for (&who, own) in &by_who {
            let group = self
                .group_of(who)
                .filter(|_| !self.phones.contains_key(who));
            let steps: Vec<_> = match (self.groups.get(who), &group) {
                (Some(group), _) => planned(own, None, group.count.value).collect(),
                (None, Some(group)) => {
                    let position = who.as_phone_of_group().map(|(_, number)| number - 1);
                    let with_group = by_who.get(group).map_or_default(|steps| &steps[..]);
                    let with_group = planned(with_group, position, 1);
                    with_group.chain(planned(own, None, 1)).collect()
                }
                (None, None) if self.phones.contains_key(who) => planned(own, None, 1).collect(),
                // This has been reported already.
                (None, None) => continue,
            };
            let group = self.groups.get(group.as_ref().unwrap_or(who));
            let opens_by_itself = group.is_some_and(|group| group.open_session_after.is_some());
            for (at, message) in order::check(who, steps, opens_by_itself) {
                let place = (at.line(), at.column());
                found.entry(place).or_insert((at, message));
            }
        }
        for (at, message) in found.into_values() {
            problems.add(at, message);
        }
    }
}

/// Steps with their places and times, see [`Planned::new`].
fn planned<'a>(
    steps: &'a [Timed<'a>],
    position: Option<u32>,
    count: u32,
) -> impl Iterator<Item = Planned<'a>> {
    let steps = steps.iter();
    steps.map(move |step| Planned::new(*step, position, count))
}
