//! The steps of a scenario in the form in which a run keeps them.

use std::time::Duration;

use rusty_core_node::{NodeId, Time};
use rusty_core_nssf as nssf;
use rusty_core_pcf as pcf;
use rusty_core_scenario::{
    self as scenario, Action, Group, IpSessionType, IpVersion, MisbehaviorKind, Name, PhoneRate,
    PolicyChange, Repeat, Spread, Step, What, Withdrawal, chance,
};
use rusty_core_types::PduSessionId;
use rusty_core_ue::{self as ue, Command, Host};
use serde::{Deserialize, Serialize};

use super::{
    StepName,
    people::{Choice, Dice, Directory},
};
use crate::{
    Message, SetupError,
    core::{AMF, NSSF, PCF, SMF},
    simulation::{Identity, RELEASED, REMOVED, supi},
    user_plane::steering_rule,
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
    pub(super) lasts: Option<Duration>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Stage {
    pub(super) until: scenario::Part,
    pub(super) wait: Duration,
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
    Withdraw(nssf::Command, nssf::Command),
    /// What it tells the PCF, and what undoes that. The second one says also which policy it is about.
    ChangePolicy(pcf::Command, pcf::Command),
    /// It strikes messages. That is done elsewhere, see [`crate::Faults`].
    Strike,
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
    NetworkDeregister,
    NetworkCloseSession(PduSessionId),
}

/// What each phone of a group does by itself once it registers.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Habit {
    /// After how long it opens its data session.
    pub(super) wait: Duration,
    /// What it wants the session to carry.
    session_type: IpSessionType,
    /// The host with which it exchanges traffic.
    to: Host,
    /// What it sends then, and which share of the phones sends every packet.
    traffic: Option<(ue::Traffic, u8)>,
    /// Until when.
    until: Time,
}

impl Planned {
    pub(super) fn new(
        (name, step): (&Name, &Step),
        directory: &Directory,
        number: impl Fn(&Name) -> Option<u32>,
    ) -> Result<Self, SetupError> {
        let choice = |who| Choice::new(who, directory, &number);
        let (who, does) = match &step.what {
            What::Phones { who, action } => {
                (choice(who)?, Does::Tell(Order::new(action, directory)?))
            }
            What::Restart(who) => (choice(who)?, Does::Restart),
            What::Disconnect(who) => (choice(who)?, Does::Disconnect),
            What::Messages(_) => (Choice::default(), Does::Strike),
            What::WithdrawSlice(Withdrawal {
                slice,
                tracking_areas: areas,
                ..
            }) => {
                let (slice, areas) = (*slice, areas.clone());
                let restore = nssf::Command::Restore {
                    slice,
                    areas: areas.clone(),
                };
                let withdraw = nssf::Command::Withdraw { slice, areas };
                (Choice::only(NSSF), Does::Withdraw(withdraw, restore))
            }
            What::ChangePolicy(PolicyChange {
                slice,
                uplink,
                downlink,
                five_qi,
                ..
            }) => {
                let slice = *slice;
                let change = pcf::Change {
                    uplink: *uplink,
                    downlink: *downlink,
                    five_qi: *five_qi,
                };
                let change = pcf::Command::Change { slice, change };
                let revert = pcf::Command::Revert { slice };
                (Choice::only(PCF), Does::ChangePolicy(change, revert))
            }
            What::ChangePhoneRate(PhoneRate {
                uplink, downlink, ..
            }) => {
                let change = pcf::Command::LimitPhones(pcf::Limit {
                    uplink: *uplink,
                    downlink: *downlink,
                });
                let revert = pcf::Command::EndLimit;
                (Choice::only(PCF), Does::ChangePolicy(change, revert))
            }
            What::SplitTraffic(split) => {
                let slice = split.slice;
                let rule = steering_rule(split, directory.host(Some(&split.server))?);
                let rule = Box::new(rule);
                let split = pcf::Command::Split { slice, rule };
                let join = pcf::Command::Join { slice };
                (Choice::only(PCF), Does::ChangePolicy(split, join))
            }
        };
        let stages = step.stages.iter().map(|stage| Stage {
            until: stage.until,
            wait: stage.wait,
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
            lasts: step.lasts,
        })
    }

    /// The stage with this number, from 1.
    pub(super) fn stage(&self, number: u32) -> Option<&Stage> {
        let place = usize::try_from(number).ok()?.checked_sub(1)?;
        self.stages.get(place)
    }

    pub(super) fn dice(&self, seed: u64) -> Dice<'_> {
        Dice {
            seed,
            step: &self.name.step,
        }
    }
}

impl Does {
    /// Whether only one function can do it.
    pub(super) const fn is_of_function(&self) -> bool {
        matches!(self, Self::Withdraw(..) | Self::ChangePolicy(..))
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

impl Pace {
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
    fn new(action: &Action, directory: &Directory) -> Result<Self, SetupError> {
        Ok(Self::Phone(match action {
            Action::Register => Command::Register,
            Action::Deregister => Command::Deregister,
            Action::SwitchOff => Command::SwitchOff,
            Action::OpenSession(open) => open_session(open),
            Action::CloseSession(session) => Command::CloseSession(*session),
            Action::Ping(ping) => Command::Ping {
                session: ping.session,
                to: with_version(directory.host(ping.server.as_ref())?, ping.ip),
            },
            Action::NetworkDeregister => return Ok(Self::NetworkDeregister),
            Action::NetworkCloseSession(session) => {
                return Ok(Self::NetworkCloseSession(*session));
            }
            Action::Misbehave(misbehavior) => {
                return Ok(Self::Misbehave {
                    how: match misbehavior.how {
                        MisbehaviorKind::Replay => ue::Misbehavior::Replay,
                        MisbehaviorKind::Flood => ue::Misbehavior::Flood,
                        MisbehaviorKind::Malformed => ue::Misbehavior::Malformed,
                        MisbehaviorKind::WrongKeys => ue::Misbehavior::WrongKeys,
                        MisbehaviorKind::TakeOver => ue::Misbehavior::TakeOver,
                    },
                    times: misbehavior.times,
                    every: misbehavior.every,
                });
            }
        }))
    }

    /// Whether a phone that is registering or registered begins anew or leaves with this.
    pub(super) const fn ends_registration(&self) -> bool {
        matches!(
            self,
            Self::NetworkDeregister
                | Self::Phone(Command::Register | Command::Deregister | Command::SwitchOff)
        )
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
        }
    }
}

/// How often something that repeats happens in the time that is left.
fn rounds(left: Duration, every: Duration) -> u32 {
    let rounds = left.as_nanos().div_ceil(every.as_nanos().max(1));
    u32::try_from(rounds).unwrap_or(u32::MAX)
}

impl Habit {
    pub(super) fn new(group: &Group, wait: Duration, to: Host, until: Duration) -> Self {
        let traffic = group.traffic.as_ref().map(|traffic| {
            let of_phone = ue::Traffic {
                every: traffic.every,
                timing: match traffic.timing {
                    scenario::Timing::Random => ue::Timing::Random,
                    scenario::Timing::Steady => ue::Timing::Steady,
                },
                uplink: traffic.uplink,
                downlink: traffic.downlink,
                real: false,
            };
            (of_phone, traffic.real_percent)
        });
        Self {
            wait,
            session_type: group.session_type,
            to,
            traffic,
            until: Time::ZERO.after(until),
        }
    }

    /// What this phone does then. It sends nothing if the answers would come too late.
    pub(super) fn orders(
        &self,
        seed: u64,
        phone: NodeId,
        now: Time,
    ) -> impl Iterator<Item = Order> {
        let mut open = scenario::OpenSession::new(SESSION_OF_GROUP);
        open.session_type = self.session_type.into();
        let open = open_session(&open);
        let traffic = self.traffic.as_ref().filter(|_| now < self.until);
        let traffic = traffic.map(|(traffic, real_percent)| {
            let bits = chance::bits("real packets", seed, &Identity(phone));
            Command::StartTraffic {
                session: SESSION_OF_GROUP,
                to: self.to,
                traffic: ue::Traffic {
                    real: chance::is_in_share(*real_percent, bits),
                    ..*traffic
                },
                until: self.until,
            }
        });
        [Some(open), traffic]
            .into_iter()
            .flatten()
            .map(Order::Phone)
    }
}

/// Only the address of this version, if the host has it.
fn with_version(host: Host, version: Option<IpVersion>) -> Host {
    match (host, version) {
        (Host::Either { ipv4, .. }, Some(IpVersion::Ipv4)) => ipv4.into(),
        (Host::Either { ipv6, .. }, Some(IpVersion::Ipv6)) => ipv6.into(),
        (host, _) => host,
    }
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
