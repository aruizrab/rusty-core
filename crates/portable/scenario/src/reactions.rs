//! What an app does when its server does not answer.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// What an app does if its server does not answer.
///
/// What its stream would usually send stays away then, and it sends only the burst that had no answer,
/// again and again, until anything comes from the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Reaction {
    /// How long it waits for an answer, from when it wants to send.
    pub answer_within: Duration,
    /// How long it then waits at most until it tries again.
    pub first_wait: Duration,
    /// How long each further wait is, in percent of the one before.
    pub grows_by_percent: u32,
    /// The waits do not get longer than this. At least `first_wait`.
    pub longest_wait: Duration,
    /// The share of each wait that is random, in percent.
    pub random_percent: u8,
    /// How often it tries before it gives up. Without end if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tries: Option<u32>,
    /// How long it sends nothing after it gave up. Nothing if it never does.
    pub rest_for: Duration,
    /// What it does each time.
    pub each_try: EachTry,
    /// Whether it asks again although the network told it to wait.
    pub ignores_waits: bool,
}

/// How an app tries again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EachTry {
    /// It sends the burst again.
    SendAgain,
    /// It closes its data session and opens it again first.
    ReopenSession,
    /// The phone restarts its modem first, without telling the network.
    RestartModem,
}

impl Reaction {
    /// Waits longer each time, and gives up for a while. This is the default.
    ///
    /// The first and the longest wait are the defaults of the library of AWS for devices. The rest is our
    /// own assumption. ADR 21 has the sources.
    pub const PATIENT: Self = Self {
        answer_within: Duration::from_secs(10),
        first_wait: Duration::from_secs(1),
        grows_by_percent: 200,
        longest_wait: Duration::from_secs(128),
        random_percent: 50,
        tries: Some(10),
        rest_for: Duration::from_mins(15),
        each_try: EachTry::SendAgain,
        ignores_waits: false,
    };
    /// Asks every five seconds without end, like the picture frames in a case that the GSMA describes.
    pub const STUBBORN: Self = Self {
        answer_within: Duration::from_secs(5),
        first_wait: Duration::ZERO,
        grows_by_percent: 100,
        longest_wait: Duration::ZERO,
        random_percent: 0,
        tries: None,
        rest_for: Duration::ZERO,
        each_try: EachTry::SendAgain,
        ignores_waits: false,
    };
    /// Restarts its modem every minute, like the home devices in a case that the GSMA describes, and does not
    /// care how long the network told it to wait, which is our own assumption.
    pub const BROKEN: Self = Self {
        answer_within: Duration::from_secs(10),
        first_wait: Duration::from_secs(50),
        longest_wait: Duration::from_secs(50),
        each_try: EachTry::RestartModem,
        ignores_waits: true,
        ..Self::STUBBORN
    };
}
