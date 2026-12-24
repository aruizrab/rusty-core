//! What a phone exchanges with others and reports about itself.

use core::{fmt, time::Duration};

use rusty_core_codec::{
    nas::{DecodeError, GmmCause, ProtectError},
    ngap::{NasPdu, RrcEstablishmentCause},
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_node::{HideKeys, NodeId};
use rusty_core_types::{Guti, STmsi};
use serde::{Deserialize, Serialize};

/// What a phone receives and sends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// To the phone, from whoever uses it.
    Command(Command),
    /// To the gNB.
    Uplink(Uplink),
    /// From the gNB.
    Downlink(Downlink),
}

/// NAS messages carry no keys, so this changes nothing. RES* in an Authentication
/// Response stays, because it crosses the radio in the clear anyway.
impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::Command(Command::Register)
            | Self::Uplink(
                Uplink::Connect {
                    cause: _,
                    s_tmsi: _,
                    nas: NasPdu(_),
                }
                | Uplink::Nas(NasPdu(_))
                | Uplink::Release,
            )
            | Self::Downlink(Downlink::Reject | Downlink::Nas(NasPdu(_)) | Downlink::Release) => {
                self.clone()
            }
        }
    }
}

/// What the user of a phone makes it do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    /// Start an initial registration (TS 24.501 §5.5.1.2). A phone that is registered, or
    /// about to be, drops its connection and starts again, with the keys that it still
    /// has.
    Register,
}

/// What a phone tells the gNB over the radio.
///
/// This stands for the RRC messages of TS 38.331, as far as they matter to the
/// core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Uplink {
    /// The phone connects.
    Connect {
        /// Why it connects.
        cause: RrcEstablishmentCause,
        /// Its temporary identity, if it has one (TS 24.501 §5.3.1.1).
        s_tmsi: Option<STmsi>,
        /// Its first message to the core.
        nas: NasPdu,
    },
    /// Another message to the core.
    Nas(NasPdu),
    /// The phone drops the connection. There is no such message in RRC. It stands for
    /// what a gNB does to find out that a phone is gone.
    Release,
}

/// What the gNB tells a phone over the radio. See [`Uplink`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Downlink {
    /// The phone cannot connect.
    Reject,
    /// A message from the core.
    Nas(NasPdu),
    /// The connection ends, or there was none.
    Release,
}

/// What a timer of a phone is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// T3510: the network neither accepted nor rejected the registration.
    Registration,
    /// T3520: the network did not react after the phone refused its challenge.
    Challenge,
    /// T3511: time for the next attempt to register.
    ShortPause,
    /// T3502: time to try again after many attempts.
    LongPause,
    /// T3516: the answer to a challenge is no longer of use.
    AnswerLifetime,
}

/// What a phone reports about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The network proved that it is genuine, and the phone answered its challenge.
    NetworkAuthenticated,
    /// The phone refused a challenge.
    ChallengeRefused(GmmCause),
    /// Messages are protected from now on.
    Secured {
        /// How they are encrypted.
        ciphering: NasAlgorithm,
    },
    /// The phone refused to protect messages in the way that the network asked.
    SecurityRefused(GmmCause),
    /// The phone is registered.
    Registered {
        /// The temporary identity that it got.
        guti: Option<Guti>,
    },
    /// The registration ended without success.
    RegistrationFailed(Failure),
    /// The phone will register again by itself.
    WillRetry {
        /// How long it waits before that.
        after: Duration,
    },
    /// The phone dropped its connection, and stays registered.
    Disconnected(Failure),
    /// The phone is not registered any more.
    Deregistered(Failure),
    /// A message was dropped, because the phone may not trust it.
    Untrusted,
    /// The core sent something that cannot be read.
    Undecodable(DecodeError),
    /// Something arrived that does not fit what the phone is doing. It was
    /// dropped.
    Unexpected {
        /// The sender.
        from: NodeId,
    },
    /// The core reports a fault in what the phone sent.
    ReportedByCore(GmmCause),
    /// The phone could not send a message.
    NotSent(ProtectError),
}

/// Why a registration or a connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The network rejected the registration.
    Rejected(GmmCause),
    /// The network does not accept the phone's answer to the challenge, or does
    /// not want to challenge it again.
    AuthenticationRejected,
    /// The network could not prove that it is genuine.
    NetworkNotGenuine,
    /// The network did not answer in time.
    NoAnswer,
    /// The gNB turned the phone away.
    NoConnection,
    /// The connection ended too early.
    ConnectionLost,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Rejected(cause) => return write!(f, "the network rejected it ({cause:?})"),
            Self::AuthenticationRejected => "the network rejected the authentication",
            Self::NetworkNotGenuine => "the network is not genuine",
            Self::NoAnswer => "the network did not answer in time",
            Self::NoConnection => "the gNB turned the phone away",
            Self::ConnectionLost => "the connection ended too early",
        })
    }
}
