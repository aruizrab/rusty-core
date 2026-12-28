//! The section `timeline` as written.

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_types::{Dnn, PduSessionId, Snssai, Tac};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Spanned;

use super::limits::{ChangeFile, Changed, ChangedSchema, Phones, Place, Usual};
use super::spread::{StageFile, check_more_than_zero};
use super::user_plane::{Gnbs, chosen_server};
use super::values::{FiveQiNumber, Rate, Size, TacText};
use super::who::{Link, Names, WhoFile};
use super::{
    DEFAULT_SESSION, DnnText, File, NO_XN, Percent, Problems, SliceText, TIMELINE, Time, Word,
    place, present, without_default,
};
use crate::{
    Action, FaultInterface, LimitChange, LinkLimits, MessageEffect, MessageFault, Misbehavior,
    MisbehaviorKind, Name, OpenSession, PhoneRate, Ping, PolicyChange, SessionType, Step, What,
    Withdrawal,
    faults::{DATA_NETWORK, FUNCTIONS, NSSF, PCF, UPF},
};

/// The time between two messages of a phone that misbehaves only once does not matter.
const ONLY_ONCE: Duration = Duration::from_millis(100);

const ENDING: &str = "`drop`, `delay`, `change`, `duplicate`, `withdraw_slice`, `change_policy` and \
                      `change_limits`";

/// Something that happens.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct StepFile {
    /// Virtual time since the start of the run, such as "250ms".
    #[schemars(with = "Time")]
    pub(super) at: Spanned<Time>,
    /// Who does it, or to whom it happens: phones, groups of phones, gNBs or core functions by
    /// their names, some of them, or for `drop`, `delay`, `change` and `duplicate` a link. For
    /// `change_limits` a link, or a gNB for its cell.
    #[schemars(with = "WhoFile")]
    pub(super) who: Spanned<WhoFile>,
    /// What happens.
    #[serde(rename = "do")]
    #[schemars(with = "ActionWord")]
    pub(super) action: Spanned<Word<ActionWord>>,
    /// After how long it is undone: messages are safe again, a slice comes back, or a policy
    /// ends. Until the end of the run if absent.
    #[serde(default, rename = "for", deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    pub(super) lasts: Option<Spanned<Time>>,
    /// Whether it counts as a fault, so that the recording marks what follows from it. If absent,
    /// that depends on what it does.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool", transform = without_default)]
    fault: Option<bool>,
    /// They do it one after the other, in the order of their numbers, with this time in between.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    pub(super) gap: Option<Spanned<Time>>,
    /// Each one does it at a random time of its own before this much has passed.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    pub(super) over: Option<Spanned<Time>>,
    /// They do it in these parts, one after the other. Each one says how many have done it by
    /// then.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<StageFile>", length(min = 1), transform = without_default)]
    pub(super) stages: Option<Spanned<Vec<StageFile>>>,
    /// The whole step repeats, with this time from the beginning of one round to that of the
    /// next.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    pub(super) every: Option<Spanned<Time>>,
    /// How many rounds there are. Until the end of the run if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = 1), transform = without_default)]
    pub(super) times: Option<Spanned<u32>>,
    /// Number of the data session that `open_session`, `close_session`,
    /// `network_close_session` or `ping` is about. 1 if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u8", range(min = 1, max = 15), extend("default" = DEFAULT_SESSION.get()))]
    session: Option<Spanned<PduSessionId>>,
    /// The server that has to answer a `ping`, by its name in `servers`. If absent, `internet`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", extend("default" = DATA_NETWORK))]
    server: Option<Spanned<Name>>,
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
    /// The most that a data session may send after `change_policy`, or that a cell carries from phones after
    /// `change_limits`. As before if absent. Only `change_limits` takes a share or `none`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Rate>", transform = without_default)]
    uplink: Option<Spanned<Changed<Rate>>>,
    /// The most that a data session may receive after `change_policy`, or that a cell carries to phones after
    /// `change_limits`. As before if absent. Only `change_limits` takes a share or `none`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Rate>", transform = without_default)]
    downlink: Option<Spanned<Changed<Rate>>>,
    /// What each link carries in each direction after `change_limits`: a rate, a share of the usual one, such as
    /// "50%", or `none`. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Rate>", transform = without_default)]
    rate: Option<Spanned<Changed<Rate>>>,
    /// How long everything takes on the link or in the cell after `change_limits`. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Time>", transform = without_default)]
    delay: Option<Spanned<Changed<Time>>>,
    /// How much can wait after `change_limits`, for a link or for each phone of a cell. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Size>", transform = without_default)]
    queue: Option<Spanned<Changed<Size>>>,
    /// The most phones that can be connected to the gNB after `change_limits`. As before if absent. Nobody has to
    /// leave.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Phones>", transform = without_default)]
    phones: Option<Spanned<Changed<Phones>>>,
    /// The number that says how `change_policy` lets traffic be treated (5QI). As before if
    /// absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "FiveQiNumber", transform = without_default)]
    five_qi: Option<Spanned<FiveQiNumber>>,
    /// The most that all data sessions of a phone may use together after `change_policy`, for
    /// all phones. In a step without `slice`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "PhoneRateFile", transform = without_default)]
    phone_rate: Option<Spanned<PhoneRateFile>>,
}

/// What a phone may use in both directions. At least one of them.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "PhoneRate")]
struct PhoneRateFile {
    /// The most that it may send. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Rate", transform = without_default)]
    uplink: Option<Rate>,
    /// The most that it may receive. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Rate", transform = without_default)]
    downlink: Option<Rate>,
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
    /// The phone sends one ping to a server in the data network of a session.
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
    /// The phone misbehaves: it says that it comes from another gNB, to take over the connection of
    /// a phone that does.
    TakeOver,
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
    /// Needs at least one of `uplink`, `downlink` and `five_qi`. Or it lets whole phones do more
    /// or less, with `phone_rate`.
    ChangePolicy,
    /// A cell or link carries more or less. Needs at least one of `downlink`, `uplink`, `delay`, `queue` and `phones` for
    /// a cell, and of `rate`, `delay` and `queue` for links.
    ChangeLimits,
}

/// Whom a word is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum For {
    Phones,
    Links,
    Nodes,
    Gnbs,
    Function(&'static str),
    /// A link, or a gNB for its cell.
    Limits,
}

impl ActionWord {
    pub(super) const fn is_for(self) -> For {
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
            | Self::WrongKeys
            | Self::TakeOver => For::Phones,
            Self::Drop | Self::Delay | Self::Change | Self::Duplicate => For::Links,
            Self::Restart => For::Nodes,
            Self::Disconnect => For::Gnbs,
            Self::WithdrawSlice => For::Function(NSSF),
            Self::ChangePolicy => For::Function(PCF),
            Self::ChangeLimits => For::Limits,
        }
    }

    pub(super) const fn misbehavior(self) -> Option<MisbehaviorKind> {
        Some(match self {
            Self::Replay => MisbehaviorKind::Replay,
            Self::Flood => MisbehaviorKind::Flood,
            Self::Malformed => MisbehaviorKind::Malformed,
            Self::WrongKeys => MisbehaviorKind::WrongKeys,
            Self::TakeOver => MisbehaviorKind::TakeOver,
            _ => return None,
        })
    }

    /// Whether it is a fault if the step does not say it.
    const fn is_fault(self) -> bool {
        self.misbehavior().is_some() || matches!(self.is_for(), For::Links | For::Nodes | For::Gnbs)
    }

    /// Whether `for` can undo it.
    const fn can_end(self) -> bool {
        matches!(self.is_for(), For::Links | For::Function(_) | For::Limits)
    }
}

/// The kinds of nodes, as far as interfaces tell them apart.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Phone,
    Gnb,
    Upf,
    Server,
    /// By its name.
    Other(&'static str),
}

/// Between which nodes an interface is. On the SBI, everyone talks to everyone.
fn ends(interface: FaultInterface) -> &'static [Kind] {
    use Kind::{Gnb, Other, Phone, Server, Upf};
    match interface {
        FaultInterface::Radio => &[Phone, Gnb],
        FaultInterface::N2 => &[Gnb, Other("amf")],
        FaultInterface::N3 => &[Gnb, Upf],
        FaultInterface::Xn => &[Gnb],
        FaultInterface::N4 => &[Other("smf"), Upf],
        FaultInterface::N6 => &[Upf, Server],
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

pub(super) fn time(found: Option<&Spanned<Time>>) -> Option<Duration> {
    found.map(|time| time.value.0)
}

impl StepFile {
    pub(super) fn word(&self) -> ActionWord {
        self.action.value.0
    }

    pub(super) fn session(&self) -> PduSessionId {
        let written = self.session.as_ref().map(|session| session.value);
        written.unwrap_or(DEFAULT_SESSION)
    }

    /// Whether it strikes messages, restarts or disconnects a node, or changes a limit.
    pub(super) fn interferes(&self) -> bool {
        matches!(
            self.word().is_for(),
            For::Links | For::Nodes | For::Gnbs | For::Limits
        )
    }

    /// Whether there is a tracking area in which both apply.
    fn shares_areas_with(&self, other: &Self) -> bool {
        match (&self.tracking_areas, &other.tracking_areas) {
            (Some(own), Some(others)) => {
                let mut own = own.value.iter();
                own.any(|area| others.value.iter().any(|other| other.value == area.value))
            }
            _ => true,
        }
    }

    /// Reports the keys that mean nothing in this step or are missing.
    fn check_keys(&self, problems: &mut Problems) {
        let word = self.word();
        let opens = word == ActionWord::OpenSession;
        let uses = matches!(
            word,
            ActionWord::CloseSession | ActionWord::NetworkCloseSession | ActionWord::Ping
        );
        let many = matches!(word.is_for(), For::Phones | For::Nodes | For::Gnbs);
        let links = word.is_for() == For::Links;
        let withdraws = word == ActionWord::WithdrawSlice;
        let changes = word == ActionWord::ChangePolicy;
        let rates = changes || word == ActionWord::ChangeLimits;
        let of_many = "what phones do, and to `restart` and `disconnect`";
        let of_links = "`drop`, `delay`, `change` and `duplicate`";
        let of_sessions = "`open_session`, `close_session`, `network_close_session` and `ping`";
        let changing = "`change_policy` and `change_limits`";
        let slices = "`withdraw_slice` and `change_policy`";
        let policy = "`change_policy`";
        for (key, found, allowed, only) in [
            ("for", place(self.lasts.as_ref()), word.can_end(), ENDING),
            ("gap", place(self.gap.as_ref()), many, of_many),
            ("over", place(self.over.as_ref()), many, of_many),
            ("stages", place(self.stages.as_ref()), many, of_many),
            (
                "session",
                place(self.session.as_ref()),
                opens || uses,
                of_sessions,
            ),
            (
                "server",
                place(self.server.as_ref()),
                word == ActionWord::Ping,
                "`ping`, and to groups",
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
            ("uplink", place(self.uplink.as_ref()), rates, changing),
            ("downlink", place(self.downlink.as_ref()), rates, changing),
            ("five_qi", place(self.five_qi.as_ref()), changes, policy),
            (
                "phone_rate",
                place(self.phone_rate.as_ref()),
                changes,
                policy,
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

    /// Reports keys that only a changed limit has.
    fn check_no_limits(&self, problems: &mut Problems) {
        if self.word() == ActionWord::ChangeLimits {
            return;
        }
        for (key, at) in self.limits().keys() {
            if !matches!(key, "uplink" | "downlink") {
                problems.add(at, format!("`{key}` only belongs to `change_limits`"));
            }
        }
    }

    /// Reports keys that need another one, or exclude it.
    fn check_combinations(&self, problems: &mut Problems) {
        self.check_spreading_keys(problems);
        let word = self.word();
        let changes = word == ActionWord::ChangePolicy;
        let at = self.action.referenced;
        if word == ActionWord::Delay && self.by.is_none() {
            problems.add(at, "this step needs the key `by`".to_owned());
        }
        for rate in [&self.uplink, &self.downlink].into_iter().flatten() {
            if changes && !matches!(rate.value, Changed::Is(_)) {
                let message = "`change_policy` needs a rate here, such as 10Mbps".to_owned();
                problems.add(rate.referenced, message);
            }
        }
        let rates = self.uplink.is_some() || self.downlink.is_some();
        let for_sessions = rates || self.five_qi.is_some();
        if let Some(rate) = self.phone_rate.as_ref().filter(|_| changes) {
            if self.slice.is_some() || for_sessions {
                let message = "`phone_rate` is about all data sessions of a phone, so it needs a \
                               step without `slice`, `uplink`, `downlink` and `five_qi`";
                problems.add(rate.referenced, message.to_owned());
            }
            if rate.value.uplink.is_none() && rate.value.downlink.is_none() {
                let message = "this changes nothing, so add `uplink` or `downlink`";
                problems.add(rate.referenced, message.to_owned());
            }
            return;
        }
        if word == ActionWord::WithdrawSlice && self.slice.is_none() {
            problems.add(at, "this step needs the key `slice`".to_owned());
        }
        if changes && self.slice.is_none() {
            let message = "this step needs the key `slice`, or `phone_rate` for whole phones";
            problems.add(at, message.to_owned());
        }
        if changes && !for_sessions {
            let message = "this changes nothing, so add `uplink`, `downlink` or `five_qi`";
            problems.add(at, message.to_owned());
        }
    }

    /// Reports numbers with which the step, or the key itself, would never do anything.
    fn check_numbers(&self, problems: &mut Problems) {
        for (key, found) in [
            ("for", &self.lasts),
            ("gap", &self.gap),
            ("over", &self.over),
            ("every", &self.every),
        ] {
            check_more_than_zero(key, found.as_ref(), problems);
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
            ActionWord::Ping => Action::Ping(Ping {
                session: self.session(),
                server: chosen_server(self.server.clone()),
            }),
            word => word.misbehavior().map_or(Action::Register, misbehave),
        }
    }

    fn limits(&self) -> ChangeFile<'_> {
        ChangeFile {
            downlink: self.downlink.as_ref(),
            uplink: self.uplink.as_ref(),
            rate: self.rate.as_ref(),
            delay: self.delay.as_ref(),
            queue: self.queue.as_ref(),
            phones: self.phones.as_ref(),
        }
    }

    /// The cell or links that it changes, if it does that.
    fn limited(&self) -> Option<Place<'_>> {
        if self.word() != ActionWord::ChangeLimits {
            return None;
        }
        Some(match &self.who.value {
            WhoFile::Named(Names::One(gnb)) => Place::Cell(gnb),
            WhoFile::Named(Names::Several(_)) | WhoFile::Choice(_) => return None,
            WhoFile::Link(link) => Place::Links {
                interface: link.interface.value.0,
                from: link.from.as_ref().map(|name| &name.value),
                to: link.to.as_ref().map(|name| &name.value),
            },
        })
    }

    fn limit_change(&self) -> Option<LimitChange> {
        let limits = self.limits();
        Some(match self.limited()? {
            Place::Cell(gnb) => LimitChange::Cell {
                gnb: gnb.clone(),
                change: limits.of_cell(),
            },
            Place::Links {
                interface,
                from,
                to,
            } => LimitChange::Links {
                interface,
                from: from.cloned(),
                to: to.cloned(),
                change: limits.of_link(),
            },
        })
    }

    /// `None` if something is missing or does not fit, which has been reported then.
    pub(super) fn into_step(self) -> Option<Step> {
        let word = self.word();
        let by = time(self.by.as_ref());
        let effect = match word {
            ActionWord::Drop => Some(MessageEffect::Drop),
            ActionWord::Delay => Some(MessageEffect::Delay(by?)),
            ActionWord::Change => Some(MessageEffect::Change),
            ActionWord::Duplicate => Some(MessageEffect::Duplicate(by.unwrap_or_default())),
            _ => None,
        };
        let action = (word.is_for() == For::Phones).then(|| self.action());
        let (at, lasts) = (self.at.value.0, time(self.lasts.as_ref()));
        let (spread, repeat) = (self.spread(), self.repeat());
        let limits = self.limit_change();
        let stages = Self::into_stages(self.stages)?;
        let fault = self.fault.unwrap_or_else(|| word.is_fault());
        let slice = self.slice.as_ref().map(|slice| slice.value);
        let what = match word.is_for() {
            For::Limits => What::ChangeLimits(limits?),
            For::Phones => What::Phones {
                who: self.who.value.into_who()?,
                action: action?,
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
            For::Nodes => What::Restart(self.who.value.into_who()?),
            For::Gnbs => What::Disconnect(self.who.value.into_who()?),
            For::Function(NSSF) => What::WithdrawSlice(Withdrawal {
                slice: slice?,
                tracking_areas: self.tracking_areas.map(|areas| {
                    let areas = areas.value.into_iter().map(|area| area.value);
                    areas.collect()
                }),
            }),
            For::Function(_) => match self.phone_rate {
                Some(rate) => What::ChangePhoneRate(PhoneRate {
                    uplink: rate.value.uplink.map(|Rate(rate)| rate),
                    downlink: rate.value.downlink.map(|Rate(rate)| rate),
                }),
                None => What::ChangePolicy(PolicyChange {
                    slice: slice?,
                    uplink: self.uplink.and_then(|rate| rate.value.value()),
                    downlink: self.downlink.and_then(|rate| rate.value.value()),
                    five_qi: self.five_qi.map(|number| number.value.0),
                }),
            },
        };
        Some(Step {
            at,
            lasts,
            fault,
            spread,
            stages,
            repeat,
            what,
        })
    }
}

impl File {
    pub(super) fn check_steps(&self, problems: &mut Problems) {
        let first_registrations = self.first_registrations();
        let mut known = BTreeMap::new();
        for (name, step) in &self.timeline {
            if step.at.value.0 >= self.stop.at.0 {
                problems.add(
                    step.at.referenced,
                    "this step never happens, because the run stops first".to_owned(),
                );
            }
            step.check_keys(problems);
            step.check_no_limits(problems);
            step.check_numbers(problems);
            self.check_who(name, step, problems);
            if let Some(slice) = &step.slice {
                self.check_slice(slice, problems);
            }
            self.check_areas(step, problems);
            self.check_spread(step, problems);
            self.check_ping(step, &mut known, problems);
            self.check_waits(step, &first_registrations, problems);
        }
        self.check_slices_taken_twice(problems);
        self.check_phone_rates(problems);
        self.check_limit_steps(problems);
    }

    /// Reports a ping to a server to which there is no way. If the step is for some of many, that
    /// is so only if none of them has one.
    ///
    /// Many steps can name the same large group, so `known` keeps what was found for the phones and
    /// servers of the steps before.
    fn check_ping<'a>(
        &'a self,
        step: &'a StepFile,
        known: &mut BTreeMap<(&'a Name, &'a str, bool), Option<String>>,
        problems: &mut Problems,
    ) {
        if step.word() != ActionWord::Ping {
            return;
        }
        let server = step.server.as_ref();
        let at = server.map_or(step.action.referenced, |server| server.referenced);
        let server = server.map_or(DATA_NETWORK, |server| server.value.as_str());
        // Whoever is there when the step begins uses one of these.
        let there = Gnbs::Any(step.chosen_gnbs());
        if let Some(message) = self.why_no_server(server, &there, None) {
            problems.add(at, message);
            return;
        }
        let members = self.members(step);
        if !members.is_named {
            return;
        }
        let is_sure = members.is_sure;
        let mut why_not = members.of.into_iter().map(|who| {
            let who = self.moving_group_of(who).unwrap_or(who);
            let why_not = known.entry((who, server, is_sure)).or_insert_with(|| {
                // Phones that do not exist are reported elsewhere.
                let (gnbs, slice) = self.gnbs_and_slice_of(who)?;
                let gnbs = match gnbs {
                    Gnbs::Each(gnbs) if !is_sure => Gnbs::Any(gnbs),
                    gnbs => gnbs,
                };
                self.why_no_server(server, &gnbs, slice)
            });
            why_not.clone()
        });
        let message = if is_sure {
            why_not.find_map(|why_not| why_not)
        } else {
            let first = why_not.next().flatten();
            first.filter(|_| why_not.all(|why_not| why_not.is_some()))
        };
        if let Some(message) = message {
            problems.add(at, message);
        }
    }

    /// The group of this phone if it moves. All phones of such a group use the same gNBs.
    fn moving_group_of(&self, who: &Name) -> Option<&Name> {
        let (name, group) = self.groups.get_key_value(&self.group_of(who)?)?;
        group.mobility.is_some().then_some(name)
    }

    /// The gNBs that this phone or group uses, if it exists, and the slice of all of its data sessions
    /// if that is known.
    fn gnbs_and_slice_of(&self, who: &Name) -> Option<(Gnbs<'_>, Option<Snssai>)> {
        if let Some(phone) = self.phones.get(who) {
            return Some((Gnbs::Each(vec![&phone.gnb.value]), None));
        }
        if let Some(group) = self.groups.get(who) {
            return Some((group.used_gnbs(None), group.only_slice()));
        }
        let (group, number) = who.as_phone_of_group()?;
        let group = self.groups.get(&group)?;
        Some((group.used_gnbs(Some(number)), group.only_slice()))
    }

    /// When each phone or group is told to register for the first time. A step that may leave out
    /// some of them does not count.
    fn first_registrations(&self) -> BTreeMap<&Name, Duration> {
        let mut first = BTreeMap::new();
        for step in self.timeline.values() {
            if step.word() != ActionWord::Register || !self.registers_all(step) {
                continue;
            }
            for who in self.members(step).of {
                let at = first.entry(who).or_insert(step.at.value.0);
                *at = step.at.value.0.min(*at);
            }
        }
        first
    }

    /// Reports phones that would open their data session or send traffic too late. Whoever
    /// registers again may do so shortly before the end, for example to see whether that works.
    fn check_waits(
        &self,
        step: &StepFile,
        first_registrations: &BTreeMap<&Name, Duration>,
        problems: &mut Problems,
    ) {
        if step.word() != ActionWord::Register || self.have_registered(step) {
            return;
        }
        let length = step.length(self.most(step)).unwrap_or_default();
        let last = step.at.value.0.saturating_add(length);
        if last >= self.stop.at.0 {
            // This has been reported already.
            return;
        }
        for who in self.members(step).of {
            let group = self.group_of(who);
            let first = [Some(who), group.as_ref()].into_iter().flatten();
            let mut first = first.filter_map(|name| first_registrations.get(name));
            if first.any(|first| *first < step.at.value.0) {
                continue;
            }
            let group = self.groups.get(group.as_ref().unwrap_or(who));
            let wait = group.and_then(|group| Some((group, group.open_session_after.as_ref()?)));
            let Some((group, wait)) = wait else { continue };
            let opens = last.saturating_add(wait.value.0);
            let message = if opens >= self.stop.at.0 {
                "the run stops before all of these phones open their data sessions"
            } else if group.sends() && opens >= self.traffic_end() {
                "not all of these phones can send traffic, because that ends one second before the \
                 run"
            } else {
                continue;
            };
            problems.add(step.at.referenced, message.to_owned());
            return;
        }
    }

    /// Reports senders and receivers that no message of the interface has.
    pub(super) fn check_ends(&self, step: &StepFile, link: &Link, problems: &mut Problems) {
        let interface = link.interface.value.0;
        if interface == FaultInterface::Sbi && step.word() == ActionWord::Change {
            let at = step.action.referenced;
            let message = "messages on `sbi` have no octets that could change yet".to_owned();
            problems.add(at, message);
        }
        if interface == FaultInterface::Xn && self.radio.is_none() {
            problems.add(link.interface.referenced, NO_XN.to_owned());
        }
        if interface == FaultInterface::Radio && step.word() == ActionWord::ChangeLimits {
            let message = "for the radio of a gNB, write only its name".to_owned();
            problems.add(link.interface.referenced, message);
            return;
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
        // Which gNBs and servers a UPF reaches is up to the file.
        if let (Some(from), Some(to)) = (&link.from, &link.to)
            && let [(_, one), (at, other)] = found[..]
            && matches!(interface, FaultInterface::N3 | FaultInterface::N6)
            && one != other
        {
            let (upf, end) = if one == Kind::Upf {
                (from, to)
            } else {
                (to, from)
            };
            if !self.is_connected(&upf.value, &end.value) {
                let message = format!("{} does not reach {}", upf.value, end.value);
                problems.add(at, message);
            }
        }
    }

    /// The names of the functions in this run, without the UPFs.
    pub(super) fn functions(&self) -> impl Iterator<Item = &'static str> {
        let nssf = self.network.nssf.as_ref().map(|_| NSSF);
        let pcf = self.network.pcf.as_ref().map(|_| PCF);
        FUNCTIONS.into_iter().chain(nssf).chain(pcf)
    }

    /// Whether a gNB, function or anything else that is no phone has this name.
    pub(super) fn has_node(&self, name: &Name) -> bool {
        let mut parts = self.functions().chain([DATA_NETWORK, TIMELINE, UPF]);
        self.gnbs.contains_key(name)
            || self.is_upf(name.as_str())
            || self.network.servers.contains_key(name)
            || parts.any(|part| part == name.as_str())
    }

    pub(super) fn kind_of(&self, name: &Name) -> Option<Kind> {
        if self.gnbs.contains_key(name) {
            return Some(Kind::Gnb);
        }
        if self.phones.contains_key(name) || self.group_of(name).is_some() {
            return Some(Kind::Phone);
        }
        if self.is_upf(name.as_str()) {
            return Some(Kind::Upf);
        }
        if self.is_server(name.as_str()) {
            return Some(Kind::Server);
        }
        self.functions()
            .find(|other| *other == name.as_str())
            .map(Kind::Other)
    }

    /// Reports what `change_limits` cannot do.
    fn check_limit_steps(&self, problems: &mut Problems) {
        let usual = self.usual_limits().all;
        let none = LinkLimits::default();
        let own: BTreeMap<_, _> = (self.gnbs.iter())
            .map(|(name, gnb)| (name, gnb.limits(&usual)))
            .collect();
        let steps = self.timeline.values();
        let steps = steps.filter_map(|step| Some((step, step.limited()?)));
        let mut steps: Vec<_> = steps.collect();
        steps.sort_by_key(|(step, _)| (step.at.referenced.line(), step.at.referenced.column()));
        for (number, &(step, place)) in steps.iter().enumerate() {
            let limits = step.limits();
            limits.check_keys(place, step.action.referenced, problems);
            match place {
                Place::Cell(name) => {
                    if let Some(own) = own.get(name) {
                        let of = format!("the cell of {name}");
                        limits.check_values(&of, Usual::Cell(&own.cell), problems);
                    }
                }
                Place::Links {
                    interface,
                    from,
                    to,
                } => {
                    let of_gnbs = match interface {
                        FaultInterface::N2 | FaultInterface::N3 => [from, to],
                        FaultInterface::Xn => [from, None],
                        _ => {
                            let usual = usual.links.get(&interface).unwrap_or(&none);
                            limits.check_values("this link", Usual::Link(usual), problems);
                            [None; 2]
                        }
                    };
                    let is_named = |name: &&Name| of_gnbs.contains(&Some(*name));
                    let has_name = own.keys().any(&is_named);
                    let has_gnb = matches!(
                        interface,
                        FaultInterface::N2 | FaultInterface::N3 | FaultInterface::Xn
                    );
                    for (name, own) in own.iter().filter(|_| has_gnb) {
                        if has_name && !is_named(name) {
                            continue;
                        }
                        let own = own.links.get(&interface).unwrap_or(&none);
                        // What is wrong for one is wrong for the step.
                        let mut found = Problems::default();
                        let of = format!("this link of {name}");
                        limits.check_values(&of, Usual::Link(own), &mut found);
                        if !found.is_empty() {
                            problems.append(found);
                            break;
                        }
                    }
                }
            }
            let earlier = steps.iter().take(number);
            let earlier = earlier.filter(|(other, _)| other.overlaps(step, self.stop.at.0));
            let earlier: Vec<_> = earlier
                .filter(|(_, other)| self.can_meet(*other, place))
                .flat_map(|(other, _)| other.limits().keys())
                .collect();
            for (key, at) in limits.keys() {
                if let Some((_, other)) = earlier.iter().find(|(other, _)| *other == key) {
                    let place = problems.place(*other);
                    let message =
                        format!("another step changes `{key}` here at that time already, {place}");
                    problems.add(at, message);
                }
            }
        }
    }

    /// Whether a message can belong to both.
    fn can_meet(&self, one: Place<'_>, other: Place<'_>) -> bool {
        if !one.meets(&other) {
            return false;
        }
        let ends = |place| match place {
            Place::Links { from, to, .. } => (from, to),
            Place::Cell(_) => (None, None),
        };
        let ((from, to), (other_from, other_to)) = (ends(one), ends(other));
        let (Some(from), Some(to)) = (from.or(other_from), to.or(other_to)) else {
            return true;
        };
        let Place::Links { interface, .. } = one else {
            return true;
        };
        match interface {
            FaultInterface::Xn | FaultInterface::Sbi => from != to,
            // All others have two different ends.
            _ => self.kind_of(from) != self.kind_of(to),
        }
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
            |area, place| format!("tracking area {area} is already {place}"),
        );
    }

    /// Reports steps that take the same slice away, or change the same policy, at the same time.
    fn check_slices_taken_twice(&self, problems: &mut Problems) {
        let steps = self.timeline.values();
        let of_slices = steps.filter_map(|step| Some((step, step.slice.as_ref()?)));
        let mut of_slices: Vec<_> = of_slices
            .filter(|(step, _)| matches!(step.word().is_for(), For::Function(_)))
            .collect();
        of_slices.sort_by_key(|(_, slice)| (slice.referenced.line(), slice.referenced.column()));
        for (number, (step, slice)) in of_slices.iter().enumerate() {
            let word = step.word();
            let mut earlier = of_slices.iter().take(number);
            let other = earlier.find(|(other, other_slice)| {
                other.word() == word
                    && other_slice.value == slice.value
                    && other.shares_areas_with(step)
                    && other.overlaps(step, self.stop.at.0)
            });
            if let Some((_, other)) = other {
                let slice_id = slice.value;
                let message = if word == ActionWord::WithdrawSlice {
                    let step = if problems.is_known(other.referenced) {
                        "a step of the run".to_owned()
                    } else {
                        format!("the step on line {}", problems.line(other.referenced))
                    };
                    format!("slice {slice_id} is already away then, because of {step}")
                } else {
                    let place = problems.place(other.referenced);
                    format!("slice {slice_id} has another change at that time already, {place}")
                };
                problems.add(slice.referenced, message);
            }
        }
    }

    /// Reports steps that change what phones may use at the same time.
    fn check_phone_rates(&self, problems: &mut Problems) {
        let steps = self.timeline.values();
        let mut rates: Vec<_> = steps
            .filter(|step| step.word() == ActionWord::ChangePolicy)
            .filter_map(|step| Some((step, step.phone_rate.as_ref()?.referenced)))
            .collect();
        rates.sort_by_key(|(_, at)| (at.line(), at.column()));
        for (number, (step, at)) in rates.iter().enumerate() {
            let mut earlier = rates.iter().take(number);
            if let Some((_, other)) =
                earlier.find(|(other, _)| other.overlaps(step, self.stop.at.0))
            {
                let place = problems.place(*other);
                let message =
                    format!("phones have another `phone_rate` at that time already, {place}");
                problems.add(*at, message);
            }
        }
    }
}
