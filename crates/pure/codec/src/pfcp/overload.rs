//! What a UPF with too much to do adds to its messages (TS 29.244 §6.2.4).

use core::time::Duration;

use rusty_core_node::Time;
use serde::Serialize;

use super::{
    Body, OverloadFlags, Timer,
    element::{Conditions, tables},
    rules::unconditional,
};
use crate::sbi::OverloadControl;

tables! {
    /// Asks control plane functions to send less (TS 29.244 table 7.5.3.4-1).
    #[derive(Copy, Serialize)]
    OverloadInformation {
        /// A higher number means newer information.
        52 Mandatory sequence: u32,
        /// How many percent less to send.
        53 Mandatory reduction: u8,
        /// How long that holds, from when it arrives.
        55 Mandatory validity: Timer,
        /// What it is about.
        110 Flags flags: OverloadFlags,
    }
}

unconditional! { OverloadInformation }

/// The number is the time in milliseconds, which TS 29.244 §6.2.4.3.2.1 suggests. It starts over after 49 days.
const PER_NUMBER: u64 = 1_000_000;

impl From<OverloadControl> for OverloadInformation {
    fn from(told: OverloadControl) -> Self {
        let number = told.timestamp.as_nanos() / PER_NUMBER % (u64::from(u32::MAX) + 1);
        Self {
            sequence: u32::try_from(number).unwrap_or_default(),
            reduction: told.reduction,
            validity: Timer::at_least(told.validity),
            // It holds for the UPF, not only for the address of a session, which an answer that refuses one does not have.
            flags: OverloadFlags::AOCI,
        }
    }
}

impl From<OverloadInformation> for OverloadControl {
    fn from(told: OverloadInformation) -> Self {
        Self {
            timestamp: Time::from_nanos(u64::from(told.sequence) * PER_NUMBER),
            // Others count as 0 (TS 29.244 §8.2.34).
            reduction: if told.reduction > 100 {
                0
            } else {
                told.reduction
            },
            validity: told.validity.duration().unwrap_or(Duration::MAX),
        }
    }
}

impl Body {
    /// What it says about how much its sender has to do.
    #[must_use]
    pub fn overload(&self) -> Option<OverloadControl> {
        let told = match self {
            Self::SessionEstablishmentResponse(message) => message.overload,
            Self::SessionModificationResponse(message) => message.overload,
            Self::SessionDeletionResponse(message) => message.overload,
            Self::SessionReportRequest(message) => message.overload,
            _ => None,
        };
        told.map(OverloadControl::from)
    }

    /// The same message, which also says this, if it is one that can.
    #[must_use]
    pub fn telling(mut self, overload: Option<OverloadControl>) -> Self {
        let place = match &mut self {
            Self::SessionEstablishmentResponse(message) => &mut message.overload,
            Self::SessionModificationResponse(message) => &mut message.overload,
            Self::SessionDeletionResponse(message) => &mut message.overload,
            Self::SessionReportRequest(message) => &mut message.overload,
            _ => return self,
        };
        *place = overload.map(OverloadInformation::from);
        self
    }
}

#[cfg(test)]
mod tests {
    use core::net::Ipv4Addr;

    use super::*;
    use crate::pfcp::{Cause, NodeId};

    #[test]
    fn it_arrives_as_it_was_told() {
        let told = |seconds| OverloadControl {
            timestamp: Time::from_nanos(1_234_567_890_123),
            reduction: 75,
            validity: Duration::from_secs(seconds),
        };
        let sent = OverloadInformation::from(told(10));
        assert_eq!(
            (sent.sequence, sent.validity),
            (1_234_567, Timer::TwoSeconds(5))
        );
        let received = OverloadControl::from(sent);
        assert_eq!(
            (received.reduction, received.validity),
            (75, Duration::from_secs(10))
        );
        // What does not fit holds longer, never shorter.
        for (seconds, holds) in [
            (0, 0),
            (11, 12),
            (62, 62),
            (63, 120),
            (7200, 7200),
            (u64::MAX, u64::MAX),
        ] {
            let received = OverloadControl::from(OverloadInformation::from(told(seconds)));
            assert!(
                received.validity.as_secs() == holds,
                "{seconds}: {received:?}"
            );
        }
    }

    #[test]
    fn the_longest_time_has_no_end() {
        assert_eq!(Timer::at_least(Duration::MAX), Timer::Infinite);
        assert_eq!(
            Timer::at_least(Duration::from_millis(1)),
            Timer::TwoSeconds(1)
        );
    }

    #[test]
    fn all_answers_about_sessions_say_it_for_the_whole_upf() {
        // The number has 32 bits, so after 49 days it starts again.
        let told = OverloadControl {
            timestamp: Time::from_nanos(((1 << 32) + 5) * PER_NUMBER),
            reduction: 50,
            validity: Duration::from_secs(10),
        };
        let arrives = OverloadControl {
            timestamp: Time::from_nanos(5 * PER_NUMBER),
            ..told
        };
        assert_eq!(
            OverloadInformation::from(told).flags,
            OverloadFlags::AOCI,
            "not only for one address"
        );
        let node = NodeId::Ipv4(Ipv4Addr::LOCALHOST);
        for (request, says_it) in [(5, false), (50, true), (52, true), (54, true)] {
            let answer = Body::rejection(request, &node, Cause::RequestRejected, None).unwrap();
            assert_eq!(answer.overload(), None);
            let answer = answer.telling(Some(told));
            assert_eq!(answer.overload(), says_it.then_some(arrives), "{request}");
        }
    }

    #[test]
    fn a_share_of_more_than_all_is_none() {
        let told = OverloadInformation {
            sequence: 1,
            reduction: 101,
            validity: Timer::Infinite,
            flags: OverloadFlags::default(),
        };
        assert_eq!(OverloadControl::from(told).reduction, 0);
    }
}
