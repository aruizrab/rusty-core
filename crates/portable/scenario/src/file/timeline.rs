//! The section `timeline` as written.

use std::time::Duration;
use std::{fmt, iter, ptr};

use rusty_core_codec::session::BitRate;
use rusty_core_types::{
    Dnn, Gather as _, PduSessionId, Snssai, Tac,
    collections::{BTreeMap, BTreeSet},
};
use schemars::JsonSchema;
use serde::de::value::MapAccessDeserializer;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_saphyr::Location;

use super::flows::{FlowFile, FlowFiles, into_flows};
use super::functions::{Count, FunctionChangeFile, Room, UserPlaneChangeFile};
use super::limits::{ChangeFile, Changed, ChangedSchema, Delay, Phones, Place, Usual};
use super::moves::{Nowhere, ToFile};
use super::radio::{AreaFile, MobilityFile, Points, PositionFile, Speed};
use super::spread::{StageFile, check_more_than_zero};
use super::start::{SpanFile, WhenFile, Window, Windows};
use super::traffic::{self, NewTrafficFile, TrafficFile};
use super::user_plane::{Gnbs, chosen_server};
use super::values::{FiveQiNumber, Rate, ServingPriority, Size, TacText};
use super::who::{Filter, Known, Link, Members, Names, WhoFile};
use super::{
    DEFAULT_SESSION, DnnText, File, NO_N9, NO_XN, Percent, Problems, SliceText, TIMELINE, Time,
    Word, place, present, without_default,
};
use crate::{
    Action, Decibels, FaultInterface, FlowChange, GroupTraffic, LimitChange, Limited, LinkLimits,
    MessageEffect, MessageFault, Misbehavior, MisbehaviorKind, Name, OpenSession, PhoneRate, Ping,
    PolicyChange, ProfileName, SessionType, Spread, Step, What, Who, Withdrawal,
    events::Kind,
    faults::{DATA_NETWORK, EIR, FUNCTIONS, NSACF, NSSF, PCF, UPF},
    spanned::Spanned,
};

/// The time between two messages of a phone that misbehaves only once does not matter.
const ONLY_ONCE: Duration = Duration::from_millis(100);

const ENDING: &str = "`vanish`, `change_traffic`, `fail`, `disconnect`, `weaken`, `drop`, `delay`, `change`, \
                      `duplicate`, `withdraw_slice`, `change_policy` and `change_limits`";

/// What the keys for many phones or gNBs belong to.
const OF_MANY: &str = "what phones do, and to `restart`, `disconnect`, `fail` and `weaken`";

/// What the keys for messages belong to.
const OF_LINKS: &str = "`drop`, `delay`, `change` and `duplicate`";

/// Something that happens.
#[derive(Clone, Deserialize, JsonSchema)]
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
    /// Who does it, or to whom it happens: phones, gNBs, groups of either, or core functions by
    /// their names, some of them, or for `drop`, `delay`, `change` and `duplicate` a link. For
    /// `change_limits` a link, or one gNB for its cell. Only with `each_after`, it can be absent:
    /// then it is for all who did that step.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "WhoFile", transform = without_default)]
    pub(super) who: Option<Spanned<WhoFile>>,
    /// See [`File::find_members`].
    #[serde(skip)]
    pub(super) members: Members,
    /// When it was added to a run that goes on. It cannot begin before that.
    #[serde(skip)]
    pub(super) not_before: Duration,
    /// What happens.
    #[serde(rename = "do")]
    #[schemars(with = "ActionWord")]
    pub(super) action: Spanned<Word<ActionWord>>,
    /// After how long it is undone: messages are safe again, a slice comes back, a policy ends. Each
    /// phone that vanished registers again or has the traffic of before, each gNB that failed starts
    /// again, and each that lost its link to the AMF gets it back, counted from its own turn. It can
    /// be a range. Until the end of the run if absent.
    #[serde(default, rename = "for", deserialize_with = "present")]
    #[schemars(with = "SpanFile", transform = without_default)]
    pub(super) lasts: Option<Spanned<SpanFile>>,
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
    /// Whether a phone still has its keys when it comes back after `vanish`. Without it, a phone
    /// that was not deregistered before has lost them, as with an empty battery (TS 24.501 §4.4.2.1).
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool", extend("default" = false))]
    keeps_keys: Option<Spanned<bool>>,
    /// The server that has to answer a `ping`, or with which phones exchange the traffic of
    /// `change_traffic`, by its name in `servers`. If absent, `internet`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", extend("default" = DATA_NETWORK))]
    server: Option<Spanned<Name>>,
    /// What phones send and get after `change_traffic`: streams by name as in a group, or `none`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "NewTrafficFile", transform = without_default)]
    pub(super) traffic: Option<Spanned<NewTrafficFile>>,
    /// Or one of the `behaviors` in the profiles of the phones, in place of `traffic`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    pub(super) behavior: Option<Spanned<Name>>,
    /// Where `move` sends the phones: a position or an area, in which each goes to a random place.
    /// They stay there. Or the gNB to which `hand_over` brings them.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ToFile", transform = without_default)]
    pub(super) to: Option<Spanned<ToFile>>,
    /// How fast phones go to the place in `to`, such as "50km/h".
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Speed", transform = without_default)]
    pub(super) speed: Option<Spanned<Speed>>,
    /// How phones move after `move`, if they do not only go somewhere. `still` does not go here.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "MobilityFile", transform = without_default)]
    pub(super) mobility: Option<Spanned<MobilityFile>>,
    /// Where phones move after `move` with `mobility` at random.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "AreaFile", transform = without_default)]
    pub(super) area: Option<Spanned<AreaFile>>,
    /// The places that phones pass after `move` with `mobility`, for the model `path`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<PositionFile>", length(min = 2), transform = without_default)]
    pub(super) points: Option<Points>,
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
    /// For `weaken`, how much weaker the gNB sends then, in whole dB. 0 is as usual. It can be a range.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ByFile", transform = without_default)]
    by: Option<Spanned<ByFile>>,
    /// How long `weaken` takes to get there, in a straight line in dB. It goes back in the same way. At once if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    ramp: Option<Spanned<Time>>,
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
    /// The most that a cell carries from phones after `change_limits`: a rate, a share of the usual one, such as "50%",
    /// or `none`. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Rate>", transform = without_default)]
    uplink: Option<Spanned<Changed<Rate>>>,
    /// The same for what a cell carries to phones.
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
    #[schemars(with = "ChangedSchema<Delay>", transform = without_default)]
    delay: Option<Spanned<Changed<Delay>>>,
    /// How much can wait after `change_limits`, for a link or for each phone of a cell, or how many messages for a
    /// function. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Room>", transform = without_default)]
    queue: Option<Spanned<Changed<Room>>>,
    /// The most phones that can be connected to the gNB after `change_limits`. As before if absent. Nobody has to
    /// leave.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Phones>", transform = without_default)]
    phones: Option<Spanned<Changed<Phones>>>,
    /// How many messages the function handles at the same time after `change_limits`. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Count>", transform = without_default)]
    at_once: Option<Spanned<Changed<Count>>>,
    /// How long the function needs for each message after `change_limits`. A share also counts for the messages in
    /// `times`, anything else holds for them too. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Time>", transform = without_default)]
    time: Option<Spanned<Changed<Time>>>,
    /// What the UPF can do with user packets after `change_limits`. As before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "UserPlaneChangeFile", transform = without_default)]
    user_plane: Option<Spanned<UserPlaneChangeFile>>,
    /// The number that says how `change_policy` lets traffic be treated (5QI). As before if
    /// absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "FiveQiNumber", transform = without_default)]
    five_qi: Option<Spanned<FiveQiNumber>>,
    /// When it is the turn of that traffic in a full cell after `change_policy`. The lowest number goes first. As
    /// before if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ServingPriority", transform = without_default)]
    serving_priority: Option<Spanned<ServingPriority>>,
    /// The most that each data session of the slice may use after `change_policy`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "RatesFile", transform = without_default)]
    session_rate: Option<Spanned<RatesFile>>,
    /// The most that all data sessions of a phone may use together after `change_policy`, for
    /// all phones. In a step without `slice`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "RatesFile", transform = without_default)]
    phone_rate: Option<Spanned<RatesFile>>,
    /// Flows of their own for some streams after `change_policy`, by name. They are added to those of the
    /// contracts, or replace those with the same name. For the data sessions of the `slice`, or for all
    /// without it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "crate::file::SchemaMap<Name, FlowFile>", extend("minProperties" = 1), transform = without_default)]
    flows: Option<Spanned<FlowFiles>>,
    /// How much data `add_data` adds, which needs it, or `use_up_data` takes away, which takes all if it is absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Size", transform = without_default)]
    pub(super) amount: Option<Spanned<Size>>,
}

/// The most by which a gNB can get weaker, in dB.
const MAX_WEAKER: u16 = 100;

/// How much later, or how much weaker.
#[derive(Clone, Copy, JsonSchema)]
#[schemars(untagged, rename = "By")]
enum ByFile {
    /// A time, for `delay` and `duplicate`.
    Later(Time),
    /// A number of dB, for `weaken`.
    Weaker(#[schemars(range(max = MAX_WEAKER))] u16),
    /// The same, drawn once for each round of the step.
    WeakerBetween(DecibelRange),
}

/// Two numbers of dB, of which the first is lower.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DecibelRange {
    /// The least.
    #[schemars(range(max = MAX_WEAKER))]
    from: u16,
    /// What is drawn is less than this.
    #[schemars(range(max = MAX_WEAKER))]
    to: u16,
}

impl ByFile {
    /// As a time or as decibels.
    fn split(self) -> (Option<Duration>, Option<Decibels>) {
        // A higher number has been reported.
        let decibels = |number| u8::try_from(number).unwrap_or(u8::MAX);
        match self {
            Self::Later(time) => (Some(time.0), None),
            Self::Weaker(number) => (None, Some(Decibels::fixed(decibels(number)))),
            Self::WeakerBetween(DecibelRange { from, to }) => {
                (None, Some(Decibels::between(decibels(from), decibels(to))))
            }
        }
    }
}

/// An untagged enum of Serde would not say what is wrong.
impl<'de> Deserialize<'de> for ByFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TimeOrDecibels;

        impl<'de> Visitor<'de> for TimeOrDecibels {
            type Value = ByFile;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a time such as 250ms, or for `weaken` a whole number of dB such as 20")
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<ByFile, E> {
                if text.ends_with("dB") {
                    return Err(E::custom("write dB without the unit, such as 20"));
                }
                let time = Time::try_from(text.to_owned()).map_err(E::custom)?;
                Ok(ByFile::Later(time))
            }

            fn visit_u64<E: serde::de::Error>(self, number: u64) -> Result<ByFile, E> {
                // A higher one is reported with the step.
                Ok(ByFile::Weaker(u16::try_from(number).unwrap_or(u16::MAX)))
            }

            fn visit_i64<E: serde::de::Error>(self, number: i64) -> Result<ByFile, E> {
                let number = u64::try_from(number);
                let number = number.map_err(|_| E::custom("this cannot be less than zero"))?;
                self.visit_u64(number)
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<ByFile, A::Error> {
                let range = DecibelRange::deserialize(MapAccessDeserializer::new(map));
                range.map(ByFile::WeakerBetween)
            }
        }

        deserializer.deserialize_any(TimeOrDecibels)
    }
}

/// What a phone or a data session may use in both directions. At least one of them.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Rates")]
pub(super) struct RatesFile {
    /// The most that it may send. If absent, this says nothing about it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Rate", transform = without_default)]
    uplink: Option<Rate>,
    /// The most that it may receive. If absent, this says nothing about it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Rate", transform = without_default)]
    downlink: Option<Rate>,
}

impl RatesFile {
    /// Whether it says something about both directions.
    pub(super) const fn has_both(&self) -> bool {
        self.uplink.is_some() && self.downlink.is_some()
    }

    /// Whether it says nothing at all.
    pub(super) const fn is_empty(&self) -> bool {
        self.uplink.is_none() && self.downlink.is_none()
    }

    /// From the phone and to it.
    pub(super) fn into_rates(self) -> (Option<BitRate>, Option<BitRate>) {
        let rate = |rate: Option<Rate>| rate.map(|Rate(rate)| rate);
        (rate(self.uplink), rate(self.downlink))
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
    /// The phone is gone from one moment to the next and tells nobody, as with an empty battery.
    /// With `for`, it registers again after that time, if it was registered before or about to be.
    Vanish,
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
    /// The phone moves in another way, or to another place. It starts from where it is.
    Move,
    /// The phone has other traffic, or none, in place of its own. It stays so until `for` is over, or
    /// until another `change_traffic` or `resume_habits`, also if it leaves and comes back.
    ChangeTraffic,
    /// The phone goes on with its own traffic, where that would be by now if no step had changed it.
    ResumeHabits,
    /// The gNB of the phone hands it over to another one, whatever the phone hears (TS 23.502
    /// §4.9.1).
    HandOver,
    /// The phone may use `amount` more than its contract includes, until the period ends. Like the next two, this works
    /// for phones that are off too.
    AddData,
    /// `amount` of the data that the contract includes is gone, or all that is left.
    UseUpData,
    /// A new period begins for the data that the contract includes. Later ones keep their times.
    RenewData,
    /// A phone that can use two gNBs also uses this one from now on, with all its data sessions, whatever
    /// it hears (TS 37.340 §10.2.2). If it has a second gNB, this one takes its place (§10.5.2).
    AddSecondGnb,
    /// The phone only uses its first gNB from now on (TS 37.340 §10.4.2).
    ReleaseSecondGnb,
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
    /// The N2 association of the gNB is lost. With `for`, it stays away for that time. Without it, the gNB
    /// sets it up again at once.
    Disconnect,
    /// The gNB is off from one moment to the next and tells nobody, as in a power cut. With `for`, it
    /// starts again after that time, without its state.
    Fail,
    /// The gNB sends weaker by the number of dB in `by`, so that phones hear it less far. Needs the
    /// section `radio`. With `for`, it is as strong as before after that time.
    Weaken,
    /// The NSSF says that a slice is not there.
    WithdrawSlice,
    /// The PCF lets the data sessions of a slice do more or less, or treats them in another way.
    /// Needs at least one of `session_rate`, `five_qi` and `serving_priority`. Or it lets whole phones do more
    /// or less, with `phone_rate`, or gives some streams flows of their own, with `flows`.
    ChangePolicy,
    /// A cell or link carries more or less, or a core function is slower or faster. Needs at least one of `downlink`,
    /// `uplink`, `delay`, `queue` and `phones` for a cell, of `rate`, `delay` and `queue` for links, and of `at_once`,
    /// `time`, `queue` and `user_plane` for a function.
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
    /// A link, a gNB for its cell, or a core function.
    Limits,
}

impl ActionWord {
    /// What it does to messages, if it does that. `None` too if `by` is missing.
    fn effect(self, by: Option<Duration>) -> Option<MessageEffect> {
        match self {
            Self::Drop => Some(MessageEffect::Drop),
            Self::Delay => by.map(MessageEffect::Delay),
            Self::Change => Some(MessageEffect::Change),
            Self::Duplicate => Some(MessageEffect::Duplicate(by.unwrap_or_default())),
            _ => None,
        }
    }

    pub(super) const fn is_for(self) -> For {
        match self {
            Self::Register
            | Self::Deregister
            | Self::SwitchOff
            | Self::Vanish
            | Self::NetworkDeregister
            | Self::OpenSession
            | Self::CloseSession
            | Self::NetworkCloseSession
            | Self::Ping
            | Self::Move
            | Self::ChangeTraffic
            | Self::ResumeHabits
            | Self::HandOver
            | Self::AddData
            | Self::UseUpData
            | Self::RenewData
            | Self::AddSecondGnb
            | Self::ReleaseSecondGnb
            | Self::Replay
            | Self::Flood
            | Self::Malformed
            | Self::WrongKeys
            | Self::TakeOver => For::Phones,
            Self::Drop | Self::Delay | Self::Change | Self::Duplicate => For::Links,
            Self::Restart => For::Nodes,
            Self::Disconnect | Self::Fail | Self::Weaken => For::Gnbs,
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

    /// Whether it is about links or cells, and not about what somebody does.
    pub(super) const fn is_between_nodes(self) -> bool {
        matches!(self.is_for(), For::Links | For::Limits)
    }

    /// Whether `for` can undo it.
    const fn can_end(self) -> bool {
        matches!(self, Self::Vanish | Self::ChangeTraffic)
            || matches!(
                self.is_for(),
                For::Links | For::Gnbs | For::Function(_) | For::Limits
            )
    }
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
        FaultInterface::N9 => &[Upf],
        FaultInterface::Sbi => &[
            Other("amf"),
            Other("ausf"),
            Other("udm"),
            Other("smf"),
            Other(NSSF),
            Other(PCF),
            Other(EIR),
            Other(NSACF),
        ],
    }
}

pub(super) fn time(found: Option<&Spanned<Time>>) -> Option<Duration> {
    found.map(|time| time.value.0)
}

impl StepFile {
    /// Whether it changes a rate of data sessions or phones, or gives flows.
    pub(super) const fn sets_rate(&self) -> bool {
        self.session_rate.is_some() || self.phone_rate.is_some() || self.flows.is_some()
    }

    pub(super) fn word(&self) -> ActionWord {
        self.action.value.0
    }

    pub(super) fn session(&self) -> PduSessionId {
        let written = self.session.as_ref().map(|session| session.value);
        written.unwrap_or(DEFAULT_SESSION)
    }

    /// Whether it does everything at the moment when it begins.
    pub(super) fn is_together(&self) -> bool {
        self.spread() == Spread::Together && self.stages.is_none() && self.every.is_none()
    }

    /// Whether it strikes messages, restarts or disconnects a node, or changes a limit.
    pub(super) fn interferes(&self) -> bool {
        matches!(
            self.word().is_for(),
            For::Links | For::Nodes | For::Gnbs | For::Limits
        )
    }

    /// Whether it goes on until the run ends, so that it is never over.
    pub(super) const fn goes_on(&self) -> bool {
        self.every.is_some() && self.times.is_none()
    }

    /// How much later than the first round the last one begins, if there is a last one.
    pub(super) fn last_round(&self) -> Duration {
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
        let many = matches!(word.is_for(), For::Phones | For::Nodes | For::Gnbs);
        let links = word.is_for() == For::Links;
        let withdraws = word == ActionWord::WithdrawSlice;
        let changes = word == ActionWord::ChangePolicy;
        let weakens = word == ActionWord::Weaken;
        let of_sessions = "`open_session`, `close_session`, `network_close_session` and `ping`";
        let slices = "`withdraw_slice` and `change_policy`";
        let keys = [
            ("for", place(self.lasts.as_ref()), word.can_end(), ENDING),
            ("gap", place(self.gap.as_ref()), many, OF_MANY),
            ("over", place(self.over.as_ref()), many, OF_MANY),
            ("stages", place(self.stages.as_ref()), many, OF_MANY),
            (
                "session",
                place(self.session.as_ref()),
                opens || uses,
                of_sessions,
            ),
            (
                "server",
                place(self.server.as_ref()),
                matches!(word, ActionWord::Ping | ActionWord::ChangeTraffic),
                "`ping`, `change_traffic`, and the traffic of phones, groups and profiles",
            ),
            (
                "traffic",
                place(self.traffic.as_ref()),
                word == ActionWord::ChangeTraffic,
                "`change_traffic`, phones, groups and profiles",
            ),
            (
                "behavior",
                place(self.behavior.as_ref()),
                word == ActionWord::ChangeTraffic,
                "`change_traffic`",
            ),
            (
                "session_type",
                place(self.session_type.as_ref()),
                opens,
                "`open_session`",
            ),
            ("dnn", place(self.dnn.as_ref()), opens, "`open_session`"),
            (
                "keeps_keys",
                place(self.keeps_keys.as_ref()),
                word == ActionWord::Vanish,
                "`vanish`",
            ),
            ("chance", place(self.chance.as_ref()), links, OF_LINKS),
            ("skip", place(self.skip.as_ref()), links, OF_LINKS),
            ("count", place(self.count.as_ref()), links, OF_LINKS),
            (
                "by",
                place(self.by.as_ref()),
                weakens || matches!(word, ActionWord::Delay | ActionWord::Duplicate),
                "`delay`, `duplicate` and `weaken`",
            ),
            ("ramp", place(self.ramp.as_ref()), weakens, "`weaken`"),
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
                "amount",
                place(self.amount.as_ref()),
                matches!(word, ActionWord::AddData | ActionWord::UseUpData),
                "`add_data` and `use_up_data`",
            ),
        ];
        let of_policy = self.policy_keys();
        let of_policy = of_policy.map(|(key, found, only)| (key, found, changes, only));
        for (key, found, allowed, only) in keys.into_iter().chain(of_policy) {
            if let Some(at) = found
                && !allowed
            {
                problems.add(at, format!("`{key}` only belongs to {only}"));
            }
        }
        self.check_combinations(problems);
        self.check_amount(problems);
    }

    /// The keys that only `change_policy` has, where they are, and what they belong to.
    fn policy_keys(&self) -> [(&'static str, Option<Location>, &'static str); 5] {
        let policy = "`change_policy`";
        let of_priorities = "`change_policy`, to contracts and to `flows`";
        let of_flows = "`change_policy` and to contracts";
        [
            ("session_rate", place(self.session_rate.as_ref()), policy),
            ("five_qi", place(self.five_qi.as_ref()), policy),
            (
                "serving_priority",
                place(self.serving_priority.as_ref()),
                of_priorities,
            ),
            ("phone_rate", place(self.phone_rate.as_ref()), policy),
            ("flows", place(self.flows.as_ref()), of_flows),
        ]
    }

    /// Reports keys that only a changed limit has.
    fn check_no_limits(&self, problems: &mut Problems) {
        if self.word() == ActionWord::ChangeLimits {
            return;
        }
        for (key, at) in self.limits().keys() {
            let is_moved =
                matches!(key, "uplink" | "downlink") && self.word() == ActionWord::ChangePolicy;
            let message = if is_moved {
                format!(
                    "`change_policy` has this in `session_rate`, such as `session_rate: {{{key}: 10Mbps}}`"
                )
            } else {
                format!("`{key}` only belongs to `change_limits`")
            };
            problems.add(at, message);
        }
    }

    /// Reports keys that need another one, or exclude it.
    fn check_combinations(&self, problems: &mut Problems) {
        self.check_spreading_keys(problems);
        let word = self.word();
        let changes = word == ActionWord::ChangePolicy;
        let at = self.action.referenced;
        if matches!(word, ActionWord::Delay | ActionWord::Weaken) && self.by.is_none() {
            problems.add(at, "this step needs the key `by`".to_owned());
        }
        if word == ActionWord::ChangeTraffic {
            self.check_new_traffic(problems);
        }
        for rates in [&self.session_rate, &self.phone_rate].into_iter().flatten() {
            if changes && rates.value.uplink.is_none() && rates.value.downlink.is_none() {
                let message = "this changes nothing, so add `uplink` or `downlink`";
                problems.add(rates.referenced, message.to_owned());
            }
        }
        // Whoever wrote these has been told where they belong.
        let is_moved = self.uplink.is_some() || self.downlink.is_some();
        let for_sessions = self.session_rate.is_some()
            || self.five_qi.is_some()
            || self.serving_priority.is_some();
        if let Some(rate) = self.phone_rate.as_ref().filter(|_| changes) {
            if self.slice.is_some() || for_sessions || self.flows.is_some() {
                let message = "`phone_rate` is about all data sessions of a phone, so it needs a \
                               step without `slice`, `session_rate`, `five_qi`, `serving_priority` and `flows`";
                problems.add(rate.referenced, message.to_owned());
            }
            return;
        }
        if let Some(flows) = self.flows.as_ref().filter(|_| changes) {
            if for_sessions {
                let message = "`flows` leaves the ordinary flow of data sessions as it is, so it needs a \
                               step without `session_rate`, `five_qi` and `serving_priority`";
                problems.add(flows.referenced, message.to_owned());
            }
            return;
        }
        if word == ActionWord::WithdrawSlice && self.slice.is_none() {
            problems.add(at, "this step needs the key `slice`".to_owned());
        }
        if changes && self.slice.is_none() {
            let message =
                "this step needs the key `slice`, `flows`, or `phone_rate` for whole phones";
            problems.add(at, message.to_owned());
        }
        if changes && !for_sessions && !is_moved {
            let message = "this changes nothing, so add `session_rate`, `five_qi`, `serving_priority` or \
                           `flows`";
            problems.add(at, message.to_owned());
        }
    }

    fn check_new_traffic(&self, problems: &mut Problems) {
        if let Some(behavior) = &self.behavior {
            let traffic = place(self.traffic.as_ref()).map(|at| ("traffic", at));
            let server = place(self.server.as_ref()).map(|at| ("server", at));
            for (key, at) in traffic.into_iter().chain(server) {
                let message = format!(
                    "the profile says what {} is, so leave out `{key}`",
                    behavior.value
                );
                problems.add(at, message);
            }
            return;
        }
        let Some(traffic) = &self.traffic else {
            let message =
                "this step needs the key `traffic`, with streams or `none`, or the key `behavior`";
            problems.add(self.action.referenced, message.to_owned());
            return;
        };
        match (traffic.value.streams(), &self.server) {
            (Some(streams), _) => traffic::check((traffic.referenced, streams), problems),
            (None, Some(server)) => {
                let message = "there is no traffic with a server, so leave this out".to_owned();
                problems.add(server.referenced, message);
            }
            (None, None) => {}
        }
    }

    /// Reports streams in data sessions that nobody ever opens.
    fn check_new_sessions(&self, opened: &BTreeSet<PduSessionId>, problems: &mut Problems) {
        let streams = self
            .new_streams()
            .filter(|_| self.word() == ActionWord::ChangeTraffic);
        let sessions = streams
            .into_iter()
            .flat_map(|(_, it)| traffic::sessions(it));
        for (at, session) in sessions.filter(|(_, session)| !opened.contains(session)) {
            let message = format!("nobody opens data session {session}, so this sends nothing");
            problems.add(at, message);
        }
    }

    /// The streams that phones have after it, if there are any.
    pub(super) fn new_streams(&self) -> Option<(Location, &TrafficFile)> {
        let traffic = self.traffic.as_ref()?;
        Some((traffic.referenced, traffic.value.streams()?))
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
            ("ramp", &self.ramp),
        ] {
            check_more_than_zero(key, found.as_ref(), problems);
        }
        self.check_by(problems);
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

    /// Reports a time where decibels belong, and the other way around, and numbers that mean nothing.
    fn check_by(&self, problems: &mut Problems) {
        let Some(by) = &self.by else { return };
        let weakens = self.word() == ActionWord::Weaken;
        // Any other one has no use for it, which is a mistake of its own.
        if !weakens && !matches!(self.word(), ActionWord::Delay | ActionWord::Duplicate) {
            return;
        }
        let message = match by.value {
            ByFile::Later(_) if weakens => {
                "`by` has to be a whole number of dB here, such as 20".to_owned()
            }
            ByFile::Later(time) if time.0.is_zero() && self.word() == ActionWord::Delay => {
                "`by` has to be more than zero, or nothing happens".to_owned()
            }
            ByFile::Weaker(_) | ByFile::WeakerBetween(_) if !weakens => {
                "`by` has to be a time here, such as 250ms".to_owned()
            }
            ByFile::Weaker(number) | ByFile::WeakerBetween(DecibelRange { to: number, .. })
                if number > MAX_WEAKER =>
            {
                format!(
                    "`by` can be at most {MAX_WEAKER} dB, which is more than enough to silence a gNB"
                )
            }
            ByFile::WeakerBetween(DecibelRange { from, to }) if from >= to => {
                "`from` has to be less than `to`".to_owned()
            }
            _ => return,
        };
        problems.add(by.referenced, message);
    }

    /// `None` if something is missing, which has been reported then.
    fn action(&self) -> Option<Action> {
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
        Some(match self.word() {
            ActionWord::Deregister => Action::Deregister,
            ActionWord::SwitchOff => Action::SwitchOff,
            ActionWord::Vanish => Action::Vanish {
                keeps_keys: self.keeps_keys.as_ref().is_some_and(|keeps| keeps.value),
            },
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
            ActionWord::Move => Action::Move(self.movement()?),
            ActionWord::ChangeTraffic => {
                if let Some(behavior) = &self.behavior {
                    return Some(Action::Behave(behavior.value.clone()));
                }
                let streams = self.traffic.as_ref()?.value.streams();
                Action::ChangeTraffic(streams.map(|streams| GroupTraffic {
                    streams: traffic::streams(streams),
                    // Each phone sends as much of it as of its own.
                    real_percent: 100,
                    server: chosen_server(self.server.clone()),
                }))
            }
            ActionWord::ResumeHabits => Action::ResumeHabits,
            ActionWord::Ping => Action::Ping(Ping {
                session: self.session(),
                server: chosen_server(self.server.clone()),
            }),
            ActionWord::AddData => Action::AddData(self.amount().unwrap_or_default()),
            ActionWord::UseUpData => Action::UseUpData(self.amount()),
            ActionWord::RenewData => Action::RenewData,
            word => word.misbehavior().map_or(Action::Register, misbehave),
        })
    }

    fn amount(&self) -> Option<u64> {
        self.amount.as_ref().map(|amount| amount.value.0)
    }

    pub(super) fn limits(&self) -> ChangeFile<'_> {
        ChangeFile {
            downlink: self.downlink.as_ref(),
            uplink: self.uplink.as_ref(),
            rate: self.rate.as_ref(),
            delay: self.delay.as_ref(),
            queue: self.queue.as_ref(),
            phones: self.phones.as_ref(),
            of_function: FunctionChangeFile {
                at_once: self.at_once.as_ref(),
                time: self.time.as_ref(),
                queue: self.queue.as_ref(),
                user_plane: self.user_plane.as_ref(),
            },
        }
    }

    /// The cell, links or function that it changes, if it does that.
    pub(super) fn limited(&self, is_function: impl Fn(&Name) -> bool) -> Option<Place<'_>> {
        if self.word() != ActionWord::ChangeLimits {
            return None;
        }
        Some(match &self.who.as_ref()?.value {
            WhoFile::Named(Names::One(name)) if is_function(name) => Place::Function(name),
            WhoFile::Named(Names::One(gnb)) => Place::Cell(gnb),
            WhoFile::Named(Names::Several(_)) | WhoFile::Choice(_) => return None,
            WhoFile::Link(link) => Place::Links {
                interface: link.interface.value.0,
                from: link.from.as_ref().map(|name| &name.value),
                to: link.to.as_ref().map(|name| &name.value),
            },
        })
    }

    /// What it says about who goes first in a full cell.
    pub(super) const fn serving_priority(&self) -> Option<&Spanned<ServingPriority>> {
        self.serving_priority.as_ref()
    }

    /// The slice that it is about.
    pub(super) fn slice(&self) -> Option<Snssai> {
        self.slice.as_ref().map(|slice| slice.value)
    }

    /// The flows that `change_policy` gives.
    pub(super) const fn flows(&self) -> Option<&Spanned<FlowFiles>> {
        self.flows.as_ref()
    }

    /// What it changes, if it does that. `None` too if something is missing.
    pub(super) fn limit_change(&self, is_function: impl Fn(&Name) -> bool) -> Option<LimitChange> {
        let limits = self.limits();
        Some(match self.limited(is_function)? {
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
            Place::Function(function) => LimitChange::Function {
                function: function.clone(),
                change: limits.of_function.change(),
            },
        })
    }

    /// `None` if something is missing or does not fit, which has been reported then.
    ///
    /// `inherited` are those who do it if it does not say so itself. `functions` are the names of the core functions.
    pub(super) fn into_step(
        self,
        inherited: Option<Who>,
        functions: &BTreeSet<String>,
    ) -> Option<Step> {
        let word = self.word();
        let (by, weaker) = self.by.as_ref().map_or((None, None), |by| by.value.split());
        let effect = word.effect(by);
        let action = (word.is_for() == For::Phones)
            .then(|| self.action())
            .flatten();
        let gnb = self.chosen_gnb().cloned();
        let start = self.start();
        let lasts = self.lasts.as_ref().map(|lasts| lasts.value.span());
        let optional = self.optional;
        let (spread, repeat) = (self.spread(), self.repeat());
        let limits = self.limit_change(|name| functions.contains(name.as_str()));
        let stages = Self::into_stages(self.stages)?;
        let fault = self.fault.unwrap_or_else(|| word.is_fault());
        let slice = self.slice.as_ref().map(|slice| slice.value);
        let (who, link) = match self.who.map(|who| who.value) {
            None => (inherited, None),
            Some(WhoFile::Link(link)) => (None, Some(link)),
            Some(WhoFile::Named(names)) => (Some(names.into_who()), None),
            Some(WhoFile::Choice(choice)) => (Some(choice.into_who()), None),
        };
        let what = match word.is_for() {
            For::Limits => What::ChangeLimits(limits?),
            For::Phones if word == ActionWord::HandOver => What::HandOver {
                who: who?,
                to: gnb?,
            },
            For::Phones if word == ActionWord::AddSecondGnb => What::AddSecondGnb {
                who: who?,
                gnb: gnb?,
            },
            For::Phones if word == ActionWord::ReleaseSecondGnb => What::ReleaseSecondGnb(who?),
            For::Phones => What::Phones {
                who: who?,
                action: action?,
            },
            For::Links => {
                let link = link?;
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
            For::Nodes => What::Restart(who?),
            For::Gnbs if word == ActionWord::Fail => What::Fail(who?),
            For::Gnbs if word == ActionWord::Weaken => What::Weaken {
                who: who?,
                by: weaker?,
                ramp: time(self.ramp.as_ref()).unwrap_or_default(),
            },
            For::Gnbs => What::Disconnect(who?),
            For::Function(NSSF) => What::WithdrawSlice(Withdrawal {
                slice: slice?,
                tracking_areas: self.tracking_areas.map(|areas| {
                    let areas = areas.value.into_iter().map(|area| area.value);
                    areas.gather()
                }),
            }),
            For::Function(_) => {
                if let Some(rates) = self.phone_rate {
                    let (uplink, downlink) = rates.value.into_rates();
                    What::ChangePhoneRate(PhoneRate { uplink, downlink })
                } else if let Some(flows) = self.flows {
                    What::ChangeFlows(FlowChange {
                        slice,
                        flows: into_flows(flows.value),
                    })
                } else {
                    let rates = self.session_rate.map(|rates| rates.value.into_rates());
                    let (uplink, downlink) = rates.unwrap_or_default();
                    What::ChangePolicy(PolicyChange {
                        slice: slice?,
                        uplink,
                        downlink,
                        five_qi: self.five_qi.map(|number| number.value.0),
                        serving_priority: self.serving_priority.map(|it| it.value.0),
                    })
                }
            }
        };
        Some(Step {
            start,
            lasts,
            fault,
            optional,
            spread,
            stages,
            repeat,
            what,
        })
    }
}

/// Why this phone or group cannot send a ping to this server, if it cannot. The last part says
/// whether that needs all of its gNBs.
type WaysOfOne<'a> = BTreeMap<(&'a Name, Option<Snssai>, &'a str, bool), Option<String>>;

/// When the phones of this name with this profile first register. Phones without one have `None`.
type FirstRegistrations<'a> = BTreeMap<(&'a Name, Option<&'a ProfileName>), Duration>;

/// How long some of those who do a step wait before they open their data sessions.
struct Wait {
    /// When they first register, if a step says that for sure.
    first: Option<Duration>,
    /// The longest wait of these and all after them.
    of_any: Duration,
    /// The same for those who send traffic.
    of_senders: Option<Duration>,
}

/// Sorted by when they first register, with those of whom nobody knows it at the end.
type Waits = Vec<Wait>;

/// Who cannot send a ping where.
#[derive(Default)]
struct Ways<'a> {
    of_one: WaysOfOne<'a>,
    /// The same for all who do a step. Steps that name each other share them.
    of_all: BTreeMap<(*const Known, &'a str, bool), Option<String>>,
}

/// Of those who do a step, one who does not have a behavior.
type Behaving<'a> = BTreeMap<(*const Known, &'a Name), Option<String>>;

/// Why some of these cannot do something. If only some of them have to, that is so only if none of
/// them can.
fn first_reason(
    why_not: &mut impl Iterator<Item = Option<String>>,
    all_have_to: bool,
) -> Option<String> {
    if all_have_to {
        return why_not.find_map(|why_not| why_not);
    }
    let first = why_not.next().flatten();
    first.filter(|_| why_not.all(|why_not| why_not.is_some()))
}

impl File {
    pub(super) fn check_steps(&self, problems: &mut Problems) {
        self.check_starts(problems);
        let windows = self.windows();
        let first_registrations = self.first_registrations(&windows);
        let mut known = Ways::default();
        let mut nowhere = Nowhere::default();
        let mut waits = BTreeMap::new();
        let mut behaving = Behaving::default();
        let opened = self.opened_sessions();
        for (name, step) in &self.timeline {
            let window = windows.get(name).copied();
            if let Some(message) = window.and_then(|window| window.misses(self.stop.at.0)) {
                problems.add(step.start_place(), message.to_owned());
            }
            step.check_keys(problems);
            step.check_no_limits(problems);
            self.check_movement(step, &mut nowhere, problems);
            if step.word() == ActionWord::Weaken && self.radio.is_none() {
                let message =
                    "`weaken` needs the section `radio`, because without it no gNB has a range";
                problems.add(step.action.referenced, message.to_owned());
            }
            step.check_numbers(problems);
            self.check_who(name, step, &windows, problems);
            if let Some(slice) = &step.slice {
                self.check_slice(slice, problems);
            }
            self.check_areas(step, problems);
            if let Some(window) = window {
                self.check_spread(step, &window, problems);
                self.check_ping(step, &mut known, problems);
                step.check_new_sessions(&opened, problems);
                self.check_chosen_behavior(step, &mut behaving, problems);
                self.check_waits(step, &window, &first_registrations, &mut waits, problems);
            }
        }
        self.check_limit_steps(problems);
        self.check_data_steps(problems);
    }

    /// Reports a behavior that is not in the profile of everybody who could be told to do it.
    ///
    /// Many steps can be for the same phones, so `known` keeps what was found for the steps before.
    fn check_chosen_behavior<'a>(
        &'a self,
        step: &'a StepFile,
        known: &mut Behaving<'a>,
        problems: &mut Problems,
    ) {
        let Some(behavior) = step
            .behavior
            .as_ref()
            .filter(|_| step.word() == ActionWord::ChangeTraffic)
        else {
            return;
        };
        let members = &*step.members.of;
        let key = (ptr::from_ref(members), &behavior.value);
        let without = known.entry(key).or_insert_with(|| {
            members.present().find_map(|who| {
                let portions = self.portions_for(who, &members.filter);
                let mut there = portions.iter().filter(|portion| portion.count > 0);
                if portions.is_empty() {
                    return Some(who.to_string());
                }
                let without = there.find(|portion| {
                    let behaviors = portion.keys.behaviors.as_ref();
                    !behaviors.is_some_and(|all| all.value.has(&behavior.value))
                })?;
                Some(match without.name {
                    Some(profile) => format!("the profile {profile} of {who}"),
                    None => who.to_string(),
                })
            })
        });
        let misbehaves = || {
            let mut portions =
                (members.present()).flat_map(|who| self.portions_for(who, &members.filter));
            portions.any(|portion| {
                let behaviors = portion.keys.behaviors.as_ref();
                behaviors.is_some_and(|all| all.value.misbehave_in(&behavior.value))
            })
        };
        if let Some(without) = without {
            let message = format!(
                "everybody who can do this step needs the behavior {}, but {without} does not have it",
                behavior.value
            );
            problems.add(behavior.referenced, message);
        } else if misbehaves() {
            let message = format!(
                "phones misbehave in the behavior {}, and `change_traffic` can only choose traffic. For an attack at \
                 a certain moment, use a step such as `do: flood`",
                behavior.value
            );
            problems.add(behavior.referenced, message);
        }
    }

    /// The data sessions that some step opens, or that some phones open by themselves.
    fn opened_sessions(&self) -> BTreeSet<PduSessionId> {
        let steps = self.timeline.values();
        let by_steps = steps.filter(|step| step.word() == ActionWord::OpenSession);
        let mut opened: BTreeSet<_> = by_steps.map(StepFile::session).gather();
        let profiles = self.profiles.values().map(|profile| &profile.value);
        let mut all = self.groups.values().map(|group| &group.own).chain(profiles);
        if all.any(|keys| keys.open_session_after.is_some()) {
            opened.insert(DEFAULT_SESSION);
        }
        opened
    }

    /// Reports a ping or traffic to a server to which there is no way. If the step is for some of many,
    /// that is so only if none of them has one.
    ///
    /// Many steps can name the same large group, or be for the same phones, so `known` keeps what
    /// was found for the steps before.
    fn check_ping<'a>(&'a self, step: &'a StepFile, known: &mut Ways<'a>, problems: &mut Problems) {
        let is_traffic = step.word() == ActionWord::ChangeTraffic && step.new_streams().is_some();
        if step.word() != ActionWord::Ping && !is_traffic {
            return;
        }
        let server = step.server.as_ref();
        let at = server.map_or(step.action.referenced, |server| server.referenced);
        let server = server.map_or(DATA_NETWORK, |server| server.value.as_str());
        let members = &step.members;
        let of = std::ptr::from_ref(&*members.of);
        // Whoever is there when the step begins uses one of these.
        let there = Gnbs::Any(self.with_gnbs_of_groups(&step.chosen_gnbs()));
        let slices = if members.is_named {
            let slices = || self.slices_of(members.of.present(), &members.of.filter);
            members.of.slices.get_or_init(slices).as_slice()
        } else {
            &[None]
        };
        let mut why_not = slices
            .iter()
            .map(|slice| self.why_no_server(server, &there, *slice));
        if let Some(message) = why_not.next().flatten()
            && why_not.all(|why_not| why_not.is_some())
        {
            problems.add(at, message);
            return;
        }
        if !members.is_named {
            return;
        }
        let why_not = known.of_all.entry((of, server, members.is_sure));
        let why_not =
            why_not.or_insert_with(|| self.why_no_way(members, server, &mut known.of_one));
        if let Some(message) = why_not {
            problems.add(at, message.clone());
        }
    }

    /// Why these cannot send a ping to this server.
    fn why_no_way<'a>(
        &'a self,
        members: &'a Members,
        server: &'a str,
        known: &mut WaysOfOne<'a>,
    ) -> Option<String> {
        let is_sure = members.is_sure;
        let mut why_not = members.of.present().map(|name| {
            let who = self.moving_group_of(name).unwrap_or(name);
            let slices = self.slices_of(iter::once(name), &members.of.filter);
            let mut why_not = slices.into_iter().map(|slice| {
                let known = known.entry((who, slice, server, is_sure));
                let why_not = known.or_insert_with(|| {
                    // Phones that do not exist are reported elsewhere.
                    let gnbs = match self.gnbs_of(who)? {
                        Gnbs::Each(gnbs) if !is_sure => Gnbs::Any(gnbs),
                        gnbs => gnbs,
                    };
                    self.why_no_server(server, &gnbs, slice)
                });
                why_not.clone()
            });
            // Nobody knows here which slice one phone of a mixed group has.
            first_reason(&mut why_not, is_sure && self.groups.contains_key(name))
        });
        first_reason(&mut why_not, is_sure)
    }

    /// The group of this phone if it moves. All phones of such a group use the same gNBs.
    fn moving_group_of(&self, who: &Name) -> Option<&Name> {
        let (name, group) = self.groups.get_key_value(&self.group_of(who)?)?;
        group.place().is_some().then_some(name)
    }

    /// The gNBs that this phone or group uses, if it exists.
    fn gnbs_of(&self, who: &Name) -> Option<Gnbs<'_>> {
        if let Some(phone) = self.phones.get(who) {
            return Some(Gnbs::Each(vec![&phone.gnb.value]));
        }
        if let Some(group) = self.groups.get(who) {
            return Some(group.used_gnbs(None));
        }
        let (group, number) = who.as_phone_of_group()?;
        Some(self.groups.get(&group)?.used_gnbs(Some(number)))
    }

    /// The slices in which phones of these names that the filter chooses
    /// have their data sessions, each once. `None` stands for a slice that is not known.
    fn slices_of<'a>(
        &self,
        names: impl Iterator<Item = &'a Name>,
        filter: &Filter,
    ) -> Vec<Option<Snssai>> {
        let mut slices = Vec::new();
        for who in names {
            let portions = self.portions_for(who, filter).into_iter();
            let portions = portions.filter(|portion| portion.count > 0);
            let mut found: Vec<_> = portions.map(|portion| portion.only_slice()).collect();
            if found.is_empty() {
                found.push(None);
            }
            for slice in found {
                if !slices.contains(&slice) {
                    slices.push(slice);
                }
            }
        }
        slices
    }

    /// When each phone or group is told to register for the first time, at the latest. A step that
    /// may leave out some of them does not count, nor one that can begin at any time.
    fn first_registrations(&self, windows: &Windows<'_>) -> FirstRegistrations<'_> {
        // Many steps can share those who do them, so each of these is looked at only once.
        let mut earliest = BTreeMap::new();
        for (name, step) in &self.timeline {
            if step.word() != ActionWord::Register || !self.registers_all(step) {
                continue;
            }
            let Some(window) = windows.get(name).filter(|window| !window.is_open) else {
                continue;
            };
            let known = &*step.members.of;
            let (_, at) = earliest
                .entry(ptr::from_ref(known))
                .or_insert((known, window.last));
            *at = window.last.min(*at);
        }
        let mut first = BTreeMap::new();
        for (known, last) in earliest.into_values() {
            for who in known.present() {
                let mut profiles = vec![None];
                if self.groups.contains_key(who) {
                    let portions = self.portions_for(who, &known.filter).into_iter();
                    let portions = portions.filter(|portion| portion.count > 0);
                    profiles = portions.map(|portion| portion.name).collect();
                }
                for profile in profiles {
                    let at = first.entry((who, profile)).or_insert(last);
                    *at = last.min(*at);
                }
            }
        }
        first
    }

    /// Reports phones that would open their data session or send traffic too late. Whoever
    /// registers again may do so shortly before the end, for example to see whether that works.
    fn check_waits<'a>(
        &'a self,
        step: &'a StepFile,
        window: &Window,
        first_registrations: &FirstRegistrations<'a>,
        waits: &mut BTreeMap<*const Known, Waits>,
        problems: &mut Problems,
    ) {
        if step.word() != ActionWord::Register || self.have_registered(step) {
            return;
        }
        let last = window.done.saturating_sub(step.last_round());
        if last >= self.stop.at.0 {
            // This has been reported already.
            return;
        }
        let known = &*step.members.of;
        let waits = waits.entry(ptr::from_ref(known));
        let waits = waits.or_insert_with(|| self.waits(known, first_registrations));
        // Those who have registered before this step do not count.
        let new = waits.partition_point(|wait| wait.first.is_some_and(|at| at < window.first));
        let Some(longest) = waits.get(new) else {
            return;
        };
        let is_too_late =
            |wait: Option<Duration>, end| wait.is_some_and(|wait| last.saturating_add(wait) >= end);
        let message = if is_too_late(Some(longest.of_any), self.stop.at.0) {
            "the run stops before all of these phones open their data sessions"
        } else if is_too_late(longest.of_senders, self.traffic_end()) {
            "not all of these phones can send traffic, because that ends one second before the run"
        } else {
            return;
        };
        problems.add(step.start_place(), message.to_owned());
    }

    /// How long these phones wait before they open their data sessions.
    fn waits<'a>(&'a self, known: &'a Known, first: &FirstRegistrations<'a>) -> Waits {
        let mut waits = Waits::new();
        for who in known.present() {
            let group = self.group_of(who);
            for portion in self.portions_for(who, &known.filter) {
                let Some(wait) = &portion.keys.open_session_after else {
                    continue;
                };
                if portion.count == 0 {
                    continue;
                }
                let of_group = group.as_ref().map(|group| (group, portion.name));
                let names = [Some((who, portion.name)), Some((who, None)), of_group];
                let names = names.into_iter().flatten();
                let first = names.filter_map(|name| first.get(&name).copied()).min();
                waits.push(Wait {
                    first,
                    of_any: wait.value.0,
                    of_senders: portion.keys.sends_at_once().then_some(wait.value.0),
                });
            }
        }
        waits.sort_by_key(|wait| (wait.first.is_none(), wait.first));
        // From the last to the first, so that each has the longest of all after it.
        let mut longest = (Duration::ZERO, None);
        for wait in waits.iter_mut().rev() {
            longest = (longest.0.max(wait.of_any), longest.1.max(wait.of_senders));
            (wait.of_any, wait.of_senders) = longest;
        }
        waits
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
        if interface == FaultInterface::N9 && !self.connects_upfs() {
            problems.add(link.interface.referenced, NO_N9.to_owned());
        }
        let mut found = Vec::new();
        for name in link.from.iter().chain(&link.to) {
            let Some(kind) = self.kind_of(&name.value) else {
                let message = if self.gnb_groups.contains_key(&name.value) {
                    self.no_gnb(&name.value)
                } else {
                    format!("there is no node named {}", name.value)
                };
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
        // On Xn, both are gNBs, and on N9 both are UPFs.
        let are_alike = matches!(interface, FaultInterface::Xn | FaultInterface::N9);
        let is_one_node =
            matches!((&link.from, &link.to), (Some(from), Some(to)) if from.value == to.value);
        if let [(_, from), (at, to)] = found[..]
            && from == to
            && (!are_alike || is_one_node)
        {
            let message = "no message goes from such a node to another one here".to_owned();
            problems.add(at, message);
        }
        // What a UPF reaches is up to the file.
        if let (Some(from), Some(to)) = (&link.from, &link.to)
            && let [(_, one), (at, other)] = found[..]
            && matches!(
                interface,
                FaultInterface::N3 | FaultInterface::N6 | FaultInterface::N9
            )
            && (one != other || interface == FaultInterface::N9 && !is_one_node)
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
        let eir = self.network.eir.as_ref().map(|_| EIR);
        let nsacf = self.network.nsacf.as_ref().map(|_| NSACF);
        let others = nssf.into_iter().chain(pcf).chain(eir).chain(nsacf);
        FUNCTIONS.into_iter().chain(others)
    }

    /// Whether a gNB, function or anything else that is no phone has this name.
    pub(super) fn has_node(&self, name: &Name) -> bool {
        let mut parts = self.functions().chain([DATA_NETWORK, TIMELINE, UPF]);
        self.gnbs.contains_key(name)
            || self.gnb_groups.contains_key(name)
            || self.is_upf(name.as_str())
            || self.network.servers.contains_key(name)
            || parts.any(|part| part == name.as_str())
    }

    pub(super) fn kind_of(&self, name: &Name) -> Option<Kind> {
        if self.gnbs.contains_key(name) {
            return Some(Kind::Gnb);
        }
        if self.is_listed(name) || self.group_of(name).is_some() {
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
        let crate::NetworkLimits {
            all: usual,
            functions,
            ..
        } = self.usual_limits();
        let is_function = |name: &Name| self.function(name).is_some();
        let none = LinkLimits::default();
        // Many steps can be about the same links.
        let mut user_plane = BTreeMap::new();
        let own: BTreeMap<_, _> = (self.gnbs.iter())
            .map(|(name, gnb)| (name, gnb.limits(&usual)))
            .gather();
        let make_wait = self.steps_make_wait();
        let get_rates = self
            .timeline
            .values()
            .filter(|step| step.limits().has_rate());
        let get_rates = get_rates.filter_map(|step| Some(step.limited(is_function)?.whole()));
        let get_rates: BTreeSet<_> = get_rates.gather();
        for step in self.timeline.values() {
            let Some(place) = step.limited(is_function) else {
                continue;
            };
            // It is no cell, so nothing more can be said about its keys.
            if matches!(place, Place::Cell(name) if !own.contains_key(name)) {
                continue;
            }
            let limits = step.limits();
            let may_get_rate = get_rates.contains(&place.whole());
            let is_upf = matches!(place, Place::Function(name) if self.is_upf(name.as_str()));
            limits.check_keys(place, is_upf, step.action.referenced, problems);
            match place {
                Place::Cell(name) => {
                    if let Some(own) = own.get(name) {
                        let of = format!("the cell of {name}");
                        limits.check_values(&of, Usual::Cell(&own.cell), may_get_rate, problems);
                    }
                }
                Place::Function(name) => {
                    if let Some(kind) = self.function(name) {
                        let usual = functions.get(name);
                        let steps = make_wait.get(name).copied().unwrap_or_default();
                        (limits.of_function).check((name, kind), usual, steps, problems);
                    }
                }
                Place::Links {
                    interface,
                    from,
                    to,
                } => {
                    let ends = [from, to];
                    let mut found = Problems::default();
                    let mut check = |of: &dyn fmt::Display, usual: &LinkLimits| {
                        limits.check_values(of, Usual::Link(usual), may_get_rate, &mut found);
                        // What is wrong for one is wrong for the step.
                        found.is_empty()
                    };
                    match interface {
                        FaultInterface::N2 | FaultInterface::Xn => {
                            let senders = if interface == FaultInterface::Xn {
                                &ends[..1]
                            } else {
                                &ends
                            };
                            for name in at_ends(own.keys().copied(), senders) {
                                let own = own.get(name).and_then(|own| own.links.get(&interface));
                                if !check(&format!("this link of {name}"), own.unwrap_or(&none)) {
                                    break;
                                }
                            }
                        }
                        FaultInterface::N3 | FaultInterface::N4 | FaultInterface::N6 => {
                            // One that is wrong is enough.
                            let links = (user_plane.entry((interface, ends)))
                                .or_insert_with(|| self.user_plane_links(&usual, interface, &ends));
                            let _ = links.iter().all(|(ends, usual)| check(ends, usual));
                        }
                        _ => {
                            check(&"this link", usual.links.get(&interface).unwrap_or(&none));
                        }
                    }
                    problems.append(found);
                }
            }
        }
    }

    /// The links on this interface of UPFs that a step changes, with what they usually have, and between whom they are
    /// if the file says which UPFs there are. There can be very many, so of those of which a step can say the same,
    /// only one. If there is none between such nodes, as if each were connected to each.
    fn user_plane_links<'a>(
        &'a self,
        usual: &Limited,
        interface: FaultInterface,
        ends: &[Option<&Name>],
    ) -> Vec<(LinkEnds<'a>, LinkLimits)> {
        let all: Vec<_> = self.upfs().into_iter().flatten().collect();
        let changed = at_ends(all.iter().map(|(name, _)| *name), ends);
        let changed: BTreeSet<_> = changed.into_iter().collect();
        let of_upfs = all.into_iter().filter(|(name, _)| changed.contains(name));
        let of_upfs = of_upfs.map(|(name, upf)| (Some(name), Some(&upf.value)));
        let of_upfs = of_upfs.map(|(name, upf)| (name, Self::usual_link(usual, interface, upf)));
        let mut upfs: Vec<_> = of_upfs.collect();
        if upfs.is_empty() {
            upfs.push((None, Self::usual_link(usual, interface, None)));
        }
        let gnbs = match interface {
            FaultInterface::N3 => at_ends(self.gnbs.keys(), ends),
            _ => Vec::new(),
        };
        let mut named = ends.iter().copied().flatten();
        let server = named.find(|name| self.is_server(name.as_str()));
        let links = |only_connected: bool| {
            let is_connected = |upf: Option<&Name>, other: &Name| {
                !only_connected || upf.is_none_or(|upf| self.is_connected(upf, other))
            };
            let mut links = Vec::new();
            for &(upf, of_upf) in &upfs {
                if interface != FaultInterface::N3 {
                    if server.is_none_or(|server| is_connected(upf, server)) {
                        add_unlike(&mut links, LinkEnds { gnb: None, upf }, of_upf);
                    }
                    continue;
                }
                for &name in &gnbs {
                    if is_connected(upf, name) {
                        let gnb = self.gnbs.get(name);
                        let link = gnb.map_or(of_upf, |gnb| gnb.n3_limits(of_upf));
                        let gnb = Some(name);
                        add_unlike(&mut links, LinkEnds { gnb, upf }, link);
                    }
                }
            }
            links
        };
        let connected = links(true);
        if connected.is_empty() {
            links(false)
        } else {
            connected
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
}

/// Between whom a link of the user plane is, as far as the file says so.
struct LinkEnds<'a> {
    gnb: Option<&'a Name>,
    upf: Option<&'a Name>,
}

impl fmt::Display for LinkEnds<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.gnb, self.upf) {
            (Some(gnb), Some(upf)) => write!(f, "the link between {gnb} and {upf}"),
            (Some(name), None) | (None, Some(name)) => write!(f, "this link of {name}"),
            (None, None) => f.write_str("this link"),
        }
    }
}

/// Adds a link unless a step is right for it if it is right for one that is there. That only depends on which numbers
/// there are, and on the shortest queue. So there are never more than eight.
fn add_unlike<'a>(
    links: &mut Vec<(LinkEnds<'a>, LinkLimits)>,
    ends: LinkEnds<'a>,
    limits: LinkLimits,
) {
    let has = |limits: &LinkLimits| {
        let LinkLimits { rate, delay, queue } = limits;
        (rate.is_some(), delay.is_some(), queue.is_some())
    };
    match links
        .iter_mut()
        .find(|(_, known)| has(known) == has(&limits))
    {
        Some(known) if limits.queue < known.1.queue => *known = (ends, limits),
        Some(_) => {}
        None => links.push((ends, limits)),
    }
}

/// Those of these names that are at one of the ends, or all of them if none is.
fn at_ends<'a>(names: impl Iterator<Item = &'a Name>, ends: &[Option<&Name>]) -> Vec<&'a Name> {
    let all: Vec<_> = names.collect();
    let found = all.iter().copied();
    let found = found.filter(|name| ends.contains(&Some(name)));
    let found: Vec<_> = found.collect();
    if found.is_empty() { all } else { found }
}
