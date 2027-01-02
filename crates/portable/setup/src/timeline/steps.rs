//! The steps of a scenario in the form in which a run keeps them.

use std::{net::Ipv4Addr, time::Duration};

use rusty_core_node::{NodeId, Time};
use rusty_core_pcf as pcf;
use rusty_core_radio::Mobility;
use rusty_core_scenario::{
    self as scenario, Action, Decibels, FlowChange, GroupTraffic, LimitChange, MisbehaviorKind,
    Name, PhoneRate, PolicyChange, Repeat, Source, Span, Spread, Step, What, Withdrawal, chance,
    traffic_end, traffic_key,
};
use rusty_core_types::{Gather as _, PduSessionId, collections::BTreeMap};
use rusty_core_ue::{self as ue, Command, NewTraffic};
use serde::{Deserialize, Serialize};

use super::{
    StepName,
    people::{Choice, Dice, Directory},
};
use crate::{
    Message, SetupError,
    changes::Setting,
    core::{AMF, NSSF, PCF, SMF},
    simulation::{Identity, RELEASED, REMOVED, apps, supi},
};

/// The data session of the phones in a group.
const SESSION_OF_GROUP: PduSessionId = match PduSessionId::new(1) {
    Ok(session) => session,
    Err(_) => panic!("1 is a valid number"),
};

/// A step that will happen, or did.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Planned {
    pub(super) name: StepName,
    pub(super) who: Choice,
    pub(super) does: Does,
    pub(super) pace: Pace,
    /// How many have done it after each stage, and how long after the one before each begins.
    pub(super) stages: Vec<Stage>,
    /// The time from one round to the next, and how many there are.
    pub(super) repeat: Option<(Duration, Option<u32>)>,
    /// The shortest and the longest time after which each round is undone.
    lasts: Option<(Duration, Duration)>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Stage {
    pub(super) until: scenario::Part,
    pub(super) wait: Duration,
    /// Whether the seed drew that from a range.
    pub(super) is_drawn: bool,
    pub(super) pace: Pace,
}

/// See [`Spread`].
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum Pace {
    Together,
    Gap(Duration),
    Over(Duration),
}

/// What a step does to each of those whom it concerns.
#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Does {
    Tell(Order),
    Restart,
    Disconnect,
    Fail,
    SwitchOn,
    SwitchOff,
    /// The signal of the gNB gets weaker, and for how long it does so.
    Weaken(Decibels, Duration),
    /// The gNB of each phone hands it over to this one.
    HandOver(NodeId),
    /// The gNB of each phone has this one serve it too.
    AddSecond(NodeId),
    /// The gNB of each phone ends what its second one does for it.
    ReleaseSecond,
    /// Only one function has this setting.
    Set(Setting),
    /// It strikes messages. That is done elsewhere, see [`crate::Faults`].
    Strike,
    /// It changes limits, which is done elsewhere too, see [`crate::limits`].
    ChangeLimits,
}

/// What a phone is told, or the network about it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Order {
    Phone(Command),
    /// Until the end of the run if `times` is absent.
    Misbehave {
        how: ue::Misbehavior,
        times: Option<u32>,
        every: Duration,
    },
    /// Each phone goes to random places of its own, if there are any. The seed and the purpose
    /// decide which.
    Move {
        mobility: Mobility,
        purpose: String,
        seed: u64,
    },
    /// Each phone has streams of its own, or none, until this step ends.
    ChangeTraffic {
        /// The number of the step, and its name.
        step: (u32, String),
        traffic: Option<(Ipv4Addr, GroupTraffic)>,
        seed: u64,
    },
    NetworkDeregister,
    NetworkCloseSession(PduSessionId),
    ChangeData(DataChange),
}

/// What happens to the data that the contract of a phone includes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum DataChange {
    Add(u64),
    /// All that is left if there is no number.
    UseUp(Option<u64>),
    Renew,
}

impl Planned {
    pub(super) fn new(
        (name, step): (&Name, &Step),
        seed: u64,
        directory: &Directory,
        number: impl Fn(&Name) -> Option<u32>,
    ) -> Result<Self, SetupError> {
        let choice = |who| Choice::new(who, directory, &number);
        let (who, does) = match &step.what {
            What::Phones { who, action } => (
                choice(who)?,
                Does::Tell(Order::new(action, directory, (name, number(name)), seed)?),
            ),
            What::HandOver { who, to } => (choice(who)?, Does::HandOver(directory.node(to)?)),
            What::AddSecondGnb { who, gnb } => {
                (choice(who)?, Does::AddSecond(directory.node(gnb)?))
            }
            What::ReleaseSecondGnb(who) => (choice(who)?, Does::ReleaseSecond),
            What::Restart(who) => (choice(who)?, Does::Restart),
            What::Disconnect(who) => (choice(who)?, Does::Disconnect),
            What::Fail(who) => (choice(who)?, Does::Fail),
            What::SwitchOn(who) => (choice(who)?, Does::SwitchOn),
            What::SwitchOff(who) => (choice(who)?, Does::SwitchOff),
            What::Weaken { who, by, ramp } => (choice(who)?, Does::Weaken(*by, *ramp)),
            What::Messages(_) => (Choice::default(), Does::Strike),
            What::ChangeLimits(LimitChange::Links { .. }) => {
                (Choice::default(), Does::ChangeLimits)
            }
            What::ChangeLimits(LimitChange::Cell { gnb, .. }) => {
                (Choice::only(directory.node(gnb)?), Does::ChangeLimits)
            }
            What::ChangeLimits(LimitChange::Function { function, .. }) => {
                (Choice::only(directory.node(function)?), Does::ChangeLimits)
            }
            What::WithdrawSlice(Withdrawal {
                slice,
                tracking_areas: areas,
                ..
            }) => {
                let away = Setting::Away(*slice, areas.clone());
                (Choice::only(NSSF), Does::Set(away))
            }
            What::ChangePolicy(PolicyChange {
                slice,
                uplink,
                downlink,
                five_qi,
                serving_priority,
                ..
            }) => {
                let change = pcf::Change {
                    uplink: *uplink,
                    downlink: *downlink,
                    five_qi: *five_qi,
                    priority: *serving_priority,
                };
                (
                    Choice::only(PCF),
                    Does::Set(Setting::Policy(*slice, change)),
                )
            }
            What::ChangePhoneRate(PhoneRate {
                uplink, downlink, ..
            }) => {
                let limit = pcf::Limit {
                    uplink: *uplink,
                    downlink: *downlink,
                };
                (Choice::only(PCF), Does::Set(Setting::PhoneRate(limit)))
            }
            What::ChangeFlows(FlowChange { slice, flows, .. }) => {
                let flows = Setting::Flows((*slice, flows.clone()));
                (Choice::only(PCF), Does::Set(flows))
            }
        };
        let stages = step
            .stages
            .iter()
            .zip(1_u32..)
            .map(|(stage, number)| Stage {
                until: stage.until,
                wait: (stage.wait).draw(&format!("wait/{number}"), seed, name.as_str()),
                is_drawn: !stage.wait.is_fixed(),
                pace: stage.spread.into(),
            });
        Ok(Self {
            name: StepName {
                step: name.to_string(),
                fault: step.fault,
            },
            who,
            does,
            pace: step.spread.into(),
            stages: stages.collect(),
            repeat: step
                .repeat
                .map(|Repeat { every, times, .. }| (every, times)),
            lasts: step.lasts.map(|lasts| (lasts.from, lasts.to)),
        })
    }

    /// The stage with this number, from 1.
    pub(super) fn stage(&self, number: u32) -> Option<&Stage> {
        let place = usize::try_from(number).ok()?.checked_sub(1)?;
        self.stages.get(place)
    }

    /// When the step is over if it begins now with these, or in these parts if there are stages.
    /// `None` if it goes on until the run ends.
    pub(super) fn over(
        &self,
        now: Time,
        members: &Members,
        parts: &[Vec<NodeId>],
        seed: u64,
    ) -> Option<Time> {
        let (rounds, round) = self.last_round()?;
        let lasts = self
            .lasts(round, seed)
            .map_or(Duration::ZERO, |(time, _)| time);
        let mut stages = self.stages.iter().zip(parts);
        let Some((_, first)) = stages.next() else {
            let length = self.pace.length(members.len());
            return Some(members.last(now).after(rounds).after(length).after(lasts));
        };
        let own = self
            .stages
            .first()
            .map(|stage| stage.pace.length(first.len()));
        let mut start = now;
        let mut over = now.after(own.unwrap_or_default());
        for (stage, part) in stages {
            start = start.after(stage.wait);
            over = over.max(start.after(stage.pace.length(part.len())));
        }
        Some(over.after(lasts))
    }

    /// When the part of each member is over, like [`Self::over`].
    pub(super) fn over_for_each(
        &self,
        now: Time,
        members: &Members,
        parts: &[Vec<NodeId>],
        seed: u64,
    ) -> BTreeMap<NodeId, Time> {
        let Some((rounds, round)) = self.last_round() else {
            return BTreeMap::new();
        };
        let lasts = self
            .lasts(round, seed)
            .map_or(Duration::ZERO, |(time, _)| time);
        let dice = self.dice(seed);
        let times = if self.stages.is_empty() {
            members.times(self.pace, now, round, dice)
        } else {
            let mut start = now;
            let mut times = Vec::new();
            for ((stage, part), place) in self.stages.iter().zip(parts).zip(0..) {
                if place > 0 {
                    start = start.after(stage.wait);
                }
                times.extend(stage.pace.times(part, start, 1, dice));
            }
            times
        };
        let times = times.into_iter();
        times
            .map(|(at, node)| (node, at.after(rounds).after(lasts)))
            .gather()
    }

    /// How much later than the first round the last one begins, and its number. `None` if there is
    /// no last one.
    fn last_round(&self) -> Option<(Duration, u32)> {
        if let Does::Tell(Order::Misbehave { times, every, .. }) = &self.does {
            // They do all rounds by themselves.
            return Some((every.saturating_mul((*times)?.saturating_sub(1)), 1));
        }
        let Some((every, rounds)) = self.repeat else {
            return Some((Duration::ZERO, 1));
        };
        let rounds = rounds?;
        Some((every.saturating_mul(rounds.saturating_sub(1)), rounds))
    }

    /// After how long this round is undone, and whether that was drawn from a range.
    pub(super) fn lasts(&self, round: u32, seed: u64) -> Option<(Duration, bool)> {
        let (from, to) = self.lasts?;
        let span = Span::between(from, to);
        let step = &self.name.step;
        let time = match round {
            1 => span.draw("for", seed, step),
            _ => span.draw(&format!("for/{round}"), seed, step),
        };
        Some((time, !span.is_fixed()))
    }

    /// How much weaker a gNB gets in this round, in hundredths of a dB.
    pub(super) fn weaker_by(&self, by: Decibels, round: u32, seed: u64) -> u16 {
        let step = &self.name.step;
        match round {
            1 => by.draw("by", seed, step),
            _ => by.draw(&format!("by/{round}"), seed, step),
        }
    }

    pub(super) fn dice(&self, seed: u64) -> Dice<'_> {
        Dice {
            seed,
            step: &self.name.step,
        }
    }
}

impl Does {
    /// Whether a gNB can be off because of it, or start.
    pub(super) const fn switches(&self) -> bool {
        matches!(self, Self::Fail | Self::SwitchOn | Self::SwitchOff)
    }

    /// Whether only one function can do it.
    pub(super) const fn is_of_function(&self) -> bool {
        matches!(self, Self::Set(_))
    }

    /// Whether it is about links or cells, and not about what nodes do.
    pub(super) const fn is_between_nodes(&self) -> bool {
        matches!(self, Self::Strike | Self::ChangeLimits)
    }
}

impl From<Spread> for Pace {
    fn from(spread: Spread) -> Self {
        match spread {
            Spread::Together => Self::Together,
            Spread::Gap(gap) => Self::Gap(gap),
            Spread::Over(time) => Self::Over(time),
        }
    }
}

/// Those who do a step, or a round of it.
#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Members {
    /// They begin together.
    Together(Vec<NodeId>),
    /// Each has a moment of its own to begin.
    Each {
        own: Vec<(Time, NodeId)>,
        /// When the last one can begin at the latest, as the file says.
        last: Time,
    },
}

impl Members {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Together(nodes) => nodes.len(),
            Self::Each { own, .. } => own.len(),
        }
    }

    /// The same ones, this much later.
    pub(super) fn later(self, by: Duration) -> Self {
        match self {
            Self::Together(nodes) => Self::Together(nodes),
            Self::Each { mut own, last } => {
                for (at, _) in &mut own {
                    *at = at.after(by);
                }
                let last = last.after(by);
                Self::Each { own, last }
            }
        }
    }

    /// When each does it in this round, the last one first. Those who begin together do so at
    /// `start`.
    pub(super) fn times(
        &self,
        pace: Pace,
        start: Time,
        round: u32,
        dice: Dice<'_>,
    ) -> Vec<(Time, NodeId)> {
        let own = match self {
            Self::Together(nodes) => return pace.times(nodes, start, round, dice),
            Self::Each { own, .. } => own,
        };
        // What it adds to the moment of each.
        let nodes: Vec<_> = own.iter().map(|(_, node)| *node).collect();
        let added = match pace {
            Pace::Over(_) => pace.times(&nodes, Time::ZERO, round, dice),
            Pace::Together | Pace::Gap(_) => Vec::new(),
        };
        let added: BTreeMap<_, _> = added.into_iter().map(|(time, node)| (node, time)).gather();
        let time = |(at, node): &(Time, NodeId)| {
            let added = added.get(node).map(|time| time.since(Time::ZERO));
            (at.after(added.unwrap_or_default()), *node)
        };
        let mut times: Vec<_> = own.iter().map(time).collect();
        times.sort_by_key(|(time, _)| *time);
        times.reverse();
        times
    }

    /// The last moment at which one of them can begin.
    fn last(&self, start: Time) -> Time {
        match self {
            Self::Together(_) => start,
            Self::Each { last, .. } => *last,
        }
    }
}

impl Pace {
    /// How long it takes until so many have done it.
    pub(super) fn length(self, count: usize) -> Duration {
        match self {
            Self::Together => Duration::ZERO,
            Self::Gap(gap) => {
                let before_last = u32::try_from(count.saturating_sub(1));
                gap.saturating_mul(before_last.unwrap_or(u32::MAX))
            }
            Self::Over(time) => time,
        }
    }

    /// When each of these does it, the last one first. They queue in the order in which they are.
    /// `round` counts from 1.
    pub(super) fn times(
        self,
        nodes: &[NodeId],
        start: Time,
        round: u32,
        dice: Dice<'_>,
    ) -> Vec<(Time, NodeId)> {
        let mut times: Vec<_> = match self {
            Self::Together => nodes.iter().map(|node| (start, *node)).collect(),
            Self::Gap(gap) => {
                let nodes = nodes.iter().zip(0..);
                let times =
                    nodes.map(|(node, place)| (start.after(gap.saturating_mul(place)), *node));
                times.collect()
            }
            Self::Over(limit) => {
                let purpose = match round {
                    1 => dice.purpose("over"),
                    _ => dice.purpose(format_args!("over/{round}")),
                };
                let time = |node| chance::time(&purpose, dice.seed, &Identity(node), limit);
                let times = nodes.iter().map(|node| (start.after(time(*node)), *node));
                let mut times: Vec<_> = times.collect();
                // Those with the same time keep their order.
                times.sort_by_key(|(time, _)| *time);
                times
            }
        };
        times.reverse();
        times
    }
}

impl Order {
    fn new(
        action: &Action,
        directory: &Directory,
        (step, number): (&Name, Option<u32>),
        seed: u64,
    ) -> Result<Self, SetupError> {
        Ok(Self::Phone(match action {
            Action::Register => Command::Register,
            Action::Deregister => Command::Deregister,
            Action::SwitchOff => Command::SwitchOff,
            Action::Vanish { keeps_keys } => Command::Vanish {
                keeps_keys: *keeps_keys,
            },
            Action::OpenSession(open) => open_session(open),
            Action::CloseSession(session) => Command::CloseSession(*session),
            Action::Ping(ping) => Command::Ping {
                session: ping.session,
                to: directory.host(ping.server.as_ref())?,
            },
            Action::Move(mobility) => {
                let dice = Dice {
                    seed,
                    step: step.as_str(),
                };
                return Ok(Self::Move {
                    mobility: mobility.clone(),
                    purpose: dice.purpose("move"),
                    seed,
                });
            }
            Action::ChangeTraffic(traffic) => {
                let traffic = traffic.as_ref().map(|traffic| {
                    let host = directory.host(traffic.server.as_ref())?;
                    Ok::<_, SetupError>((host, traffic.clone()))
                });
                return Ok(Self::ChangeTraffic {
                    step: (number.unwrap_or(u32::MAX), step.to_string()),
                    traffic: traffic.transpose()?,
                    seed,
                });
            }
            Action::Behave(behavior) => Command::ChangeTraffic {
                change: number.unwrap_or(u32::MAX),
                to: NewTraffic::Behavior {
                    name: behavior.as_str().into(),
                    // This has nothing to do with chance, so the seed is always the same.
                    key: chance::bits("behavior of a step", 0, step),
                },
            },
            Action::ResumeHabits => Command::EndTraffic { change: None },
            Action::NetworkDeregister => return Ok(Self::NetworkDeregister),
            Action::NetworkCloseSession(session) => {
                return Ok(Self::NetworkCloseSession(*session));
            }
            Action::AddData(amount) => return Ok(Self::ChangeData(DataChange::Add(*amount))),
            Action::UseUpData(amount) => return Ok(Self::ChangeData(DataChange::UseUp(*amount))),
            Action::RenewData => return Ok(Self::ChangeData(DataChange::Renew)),
            Action::Misbehave(misbehavior) => {
                return Ok(Self::Misbehave {
                    how: way_to_misbehave(misbehavior.how),
                    times: misbehavior.times,
                    every: misbehavior.every,
                });
            }
        }))
    }

    /// What the phone hears if the network ends its sessions. It may not learn why, and has to know that
    /// nobody wants them any more.
    pub(super) const fn for_phone(&self) -> Option<Command> {
        match self {
            Self::NetworkDeregister => Some(Command::StopWanting(None)),
            Self::NetworkCloseSession(session) => Some(Command::StopWanting(Some(*session))),
            _ => None,
        }
    }

    /// Whether a phone that is registering or registered begins anew or leaves with this.
    pub(super) const fn ends_registration(&self) -> bool {
        matches!(
            self,
            Self::NetworkDeregister
                | Self::Phone(
                    Command::Register
                        | Command::Deregister
                        | Command::SwitchOff
                        | Command::Vanish { .. }
                )
        )
    }

    /// Whether this counts for a phone that vanished, instead of what was to happen to it later.
    pub(super) const fn decides_over_vanished(&self) -> bool {
        match self {
            Self::Misbehave { .. } => true,
            Self::NetworkDeregister => false,
            _ => self.ends_registration(),
        }
    }

    /// The same in a round of its step, from 1. Phones go to other places in each.
    pub(super) fn in_round(mut self, round: u32) -> Self {
        if let Self::Move { purpose, .. } = &mut self
            && round > 1
        {
            *purpose = format!("{purpose}/{round}");
        }
        self
    }

    /// Whom to tell what, if this is about `phone`. The run ends at `stop`.
    pub(super) fn message(&self, phone: NodeId, now: Time, stop: Time) -> (NodeId, Message) {
        match self {
            Self::Phone(command) => (phone, command.clone().into()),
            Self::Misbehave { how, times, every } => {
                let command = Command::Misbehave {
                    how: *how,
                    count: times.unwrap_or_else(|| rounds(stop.since(now), *every)),
                    every: *every,
                };
                (phone, command.into())
            }
            Self::Move {
                mobility,
                purpose,
                seed,
            } => {
                let command = Command::Move {
                    mobility: mobility.clone(),
                    key: chance::bits(purpose, *seed, &Identity(phone)),
                };
                (phone, command.into())
            }
            Self::ChangeTraffic {
                step: (number, name),
                traffic,
                seed,
            } => {
                let supi = supi(phone);
                let apps = traffic
                    .as_ref()
                    .map(|(_, streams)| apps(streams, Source::Step(name), *seed, supi));
                let traffic = ue::Traffic {
                    host: traffic
                        .as_ref()
                        .map_or(Ipv4Addr::UNSPECIFIED, |(host, _)| *host),
                    apps: apps.unwrap_or_default(),
                    key: traffic_key(*seed, supi),
                    real: true,
                    until: Time::ZERO.after(traffic_end(stop.since(Time::ZERO))),
                };
                let command = Command::ChangeTraffic {
                    change: *number,
                    to: NewTraffic::Streams(Box::new(traffic)),
                };
                (phone, command.into())
            }
            Self::NetworkDeregister => {
                let (supi, cause) = (supi(phone), REMOVED);
                let command = rusty_core_amf::Command::Deregister { supi, cause };
                (AMF, command.into())
            }
            Self::NetworkCloseSession(session) => {
                let command = rusty_core_smf::Command::ReleaseSession {
                    supi: supi(phone),
                    session: *session,
                    cause: RELEASED,
                };
                (SMF, command.into())
            }
            Self::ChangeData(change) => {
                let supi = supi(phone);
                let command = match *change {
                    DataChange::Add(amount) => pcf::Command::AddData { supi, amount },
                    DataChange::UseUp(amount) => pcf::Command::UseUpData { supi, amount },
                    DataChange::Renew => pcf::Command::RenewData { supi },
                };
                (PCF, command.into())
            }
        }
    }
}

/// How often something that repeats happens in the time that is left.
fn rounds(left: Duration, every: Duration) -> u32 {
    let rounds = left.as_nanos().div_ceil(every.as_nanos().max(1));
    u32::try_from(rounds).unwrap_or(u32::MAX)
}

/// How a phone of a group opens its data session by itself.
pub(super) fn habit() -> Order {
    Order::Phone(open_session(&scenario::OpenSession::new(SESSION_OF_GROUP)))
}

fn open_session(open: &scenario::OpenSession) -> Command {
    use rusty_core_codec::session::SessionType;
    Command::OpenSession {
        session: open.session,
        session_type: match open.session_type {
            scenario::SessionType::Ipv4 => SessionType::Ipv4,
            scenario::SessionType::Ipv6 => SessionType::Ipv6,
            scenario::SessionType::Ipv4v6 => SessionType::Ipv4v6,
            scenario::SessionType::Ethernet => SessionType::Ethernet,
            scenario::SessionType::Unstructured => SessionType::Unstructured,
        },
        dnn: open.dnn.clone(),
    }
}

/// How a phone misbehaves that does so in this way.
pub(crate) const fn way_to_misbehave(how: MisbehaviorKind) -> ue::Misbehavior {
    match how {
        MisbehaviorKind::Replay => ue::Misbehavior::Replay,
        MisbehaviorKind::Flood => ue::Misbehavior::Flood,
        MisbehaviorKind::Malformed => ue::Misbehavior::Malformed,
        MisbehaviorKind::WrongKeys => ue::Misbehavior::WrongKeys,
        MisbehaviorKind::TakeOver => ue::Misbehavior::TakeOver,
    }
}
