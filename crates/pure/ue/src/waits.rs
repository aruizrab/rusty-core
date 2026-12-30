//! How long a phone waits before it asks for a session again after a refusal
//! (TS 24.501 §6.2.7, §6.2.8 and §6.2.12).

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::nas::{GmmCause, Timer as BackOff, sm::SmCause};
use rusty_core_node::Time;
use rusty_core_types::Dnn;
use serde::{Deserialize, Serialize};

/// How long the phone waits after some causes if the network does not say it
/// (TS 24.501 §6.4.1.4.3).
const DEFAULT_WAIT: Duration = Duration::from_mins(12);

/// What a phone may not ask for at the moment. It outlasts a registration.
///
/// These are times and not timers. What happens when one is over depends on what the phone still wants, see
/// `DataSessions::postponed`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Waits(Vec<(Scope, Until)>);

/// Which requests have to wait. A data network is the one that the phone asked for,
/// which is `None` if it left the choice to the network.
///
/// The phone never names a slice in its requests. So what the specification ties to a
/// slice is about all of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Scope {
    /// T3396: the data network has too much to do.
    Network(Option<Dnn>),
    /// T3584: the data network has too much to do in this slice.
    NetworkInSlice(Option<Dnn>),
    /// T3585: the slice has too much to do.
    Slice,
    /// The data network refused for another reason.
    Refused(Option<Dnn>),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Until {
    /// Until this moment.
    Time(Time),
    /// Until the phone is switched off, or the network lifts it.
    Forever,
}

impl Scope {
    fn concerns(&self, dnn: Option<&Dnn>) -> bool {
        match self {
            Self::Network(other) | Self::NetworkInSlice(other) | Self::Refused(other) => {
                other.as_ref() == dnn
            }
            Self::Slice => true,
        }
    }
}

impl Waits {
    /// Whether the phone may not ask for this data network now.
    pub(crate) fn forbid(&self, dnn: Option<&Dnn>, now: Time) -> bool {
        self.0.iter().any(|(scope, until)| {
            let waiting = match until {
                Until::Time(end) => now < *end,
                Until::Forever => true,
            };
            scope.concerns(dnn) && waiting
        })
    }

    /// When the phone may ask for this data network again, if only congestion keeps it from that now and the network
    /// said for how long.
    pub(crate) fn end_of_congestion(&self, dnn: Option<&Dnn>, now: Time) -> Option<Time> {
        let ends = self.0.iter().filter(|(scope, _)| scope.concerns(dnn));
        let ends = ends.map(|(scope, until)| match (scope, until) {
            (Scope::Refused(_), Until::Time(end)) if *end <= now => Some(now),
            (Scope::Refused(_), _) | (_, Until::Forever) => None,
            (_, Until::Time(end)) => Some(*end),
        });
        let last = ends.max_by_key(|end| end.unwrap_or(Time::MAX))?;
        last.filter(|end| *end > now)
    }

    /// The phone is switched off. The times go on even then (TS 24.501
    /// §6.4.1.4.2).
    pub(crate) fn switched_off(&mut self) {
        (self.0).retain(|(_, until)| matches!(until, Until::Time(_)));
    }

    /// The network wants the phone to register again (TS 24.501 §5.5.2.3.2). No time counts
    /// any more.
    pub(crate) fn registers_again(&mut self) {
        (self.0).retain(|(_, until)| matches!(until, Until::Forever));
    }

    /// The SMF refused a session (TS 24.501 §6.4.1.4.2 and §6.4.1.4.3).
    pub(crate) fn rejected(
        &mut self,
        dnn: Option<Dnn>,
        cause: SmCause,
        back_off: Option<BackOff>,
        now: Time,
    ) {
        let (scope, default) = match cause {
            SmCause::InsufficientResources => (Scope::Network(dnn), None),
            SmCause::InsufficientSliceAndDnnResources => (Scope::NetworkInSlice(dnn), None),
            SmCause::InsufficientSliceResources => (Scope::Slice, None),
            // The time does not count for these.
            SmCause::UnknownPduSessionType
            | SmCause::ReactivationRequested
            | SmCause::OutOfLadnServiceArea
            | SmCause::OnlyIpv4Allowed
            | SmCause::OnlyIpv6Allowed
            | SmCause::SessionDoesNotExist
            | SmCause::OnlyIpv4v6Allowed
            | SmCause::OnlyUnstructuredAllowed
            | SmCause::OnlyEthernetAllowed
            | SmCause::NotSupportedSscMode
            | SmCause::UasServicesNotAllowed => return,
            SmCause::OperatorDeterminedBarring
            | SmCause::MissingOrUnknownDnn
            | SmCause::ServiceOptionNotSupported
            | SmCause::RequestedServiceOptionNotSubscribed
            | SmCause::MissingOrUnknownDnnInSlice => (
                Scope::Refused(dnn),
                Some(Until::Time(now.after(DEFAULT_WAIT))),
            ),
            _ => (Scope::Refused(dnn), None),
        };
        self.set(scope, back_off, default, now);
    }

    /// The AMF did not pass a request on (TS 24.501 §6.4.1.4.2 and §6.4.1.4.3).
    pub(crate) fn not_forwarded(
        &mut self,
        dnn: Option<Dnn>,
        cause: GmmCause,
        back_off: Option<BackOff>,
        now: Time,
    ) {
        let (scope, default) = match cause {
            GmmCause::Congestion => (Scope::Network(dnn), None),
            GmmCause::InsufficientSliceAndDnnResources => (Scope::NetworkInSlice(dnn), None),
            GmmCause::InsufficientSliceResources => (Scope::Slice, None),
            GmmCause::DnnNotSupportedInSlice => (Scope::Refused(dnn), Some(Until::Forever)),
            _ => return,
        };
        self.set(scope, back_off, default, now);
    }

    /// The network released a session (TS 24.501 §6.3.3.3).
    pub(crate) fn released(
        &mut self,
        dnn: Option<Dnn>,
        cause: SmCause,
        back_off: Option<BackOff>,
        now: Time,
    ) {
        if back_off.is_none() || cause == SmCause::ReactivationRequested {
            self.modified(dnn);
            return;
        }
        let scope = match cause {
            SmCause::InsufficientResources => Scope::Network(dnn),
            SmCause::InsufficientSliceAndDnnResources => Scope::NetworkInSlice(dnn),
            SmCause::InsufficientSliceResources => Scope::Slice,
            SmCause::UserAuthenticationOrAuthorizationFailed => Scope::Refused(dnn),
            _ => return,
        };
        self.set(scope, back_off, None, now);
    }

    /// The network changed a session, and so has time for the phone again (TS 24.501
    /// §6.3.2.3).
    pub(crate) fn modified(&mut self, dnn: Option<Dnn>) {
        for scope in [
            Scope::Network(dnn.clone()),
            Scope::NetworkInSlice(dnn),
            Scope::Slice,
        ] {
            self.lift(&scope);
        }
    }

    /// Replaces the wait of this scope. `default` counts if the network says no time.
    fn set(&mut self, scope: Scope, back_off: Option<BackOff>, default: Option<Until>, now: Time) {
        let until = match back_off {
            Some(BackOff::Seconds(0)) => {
                self.lift(&scope);
                return;
            }
            Some(BackOff::Seconds(seconds)) => Until::Time(now.after(Duration::from_secs(seconds))),
            Some(BackOff::Deactivated) => Until::Forever,
            None => match default {
                Some(until) => until,
                None => return,
            },
        };
        self.lift(&scope);
        self.0.push((scope, until));
    }

    fn lift(&mut self, scope: &Scope) {
        self.0.retain(|(other, _)| other != scope);
    }
}
