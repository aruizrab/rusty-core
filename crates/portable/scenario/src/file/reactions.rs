//! What an app does when its server does not answer, as written.

use std::time::Duration;

use schemars::JsonSchema;
use serde_json::Value as Json;

use super::{Percent, Time, habits::text, without_default};
use crate::{
    EachTry, Reaction,
    yaml::{Node, WrongAt, Yaml},
};

/// The shortest time that an app can wait for an answer. This is our choice, as for the time between the bursts of a
/// host.
const LEAST_ANSWER_TIME: Duration = Duration::from_millis(1);
/// The most that each wait can be longer than the one before. This is our choice.
const MOST_GROWTH: f64 = 100.0;

/// What an app does when its server does not answer: a word, or a map that changes some values of what the
/// word stands for.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the keys in the schema")]
#[schemars(untagged, rename = "OnFailure")]
pub(super) enum OnFailureFile {
    Like(LikeFile),
    Changed(Box<ReactionFile>),
}

/// A reaction by its name.
#[derive(Clone, Copy, JsonSchema)]
#[expect(dead_code, reason = "only describes the words in the schema")]
#[schemars(rename = "ReactionName", rename_all = "snake_case")]
pub(super) enum LikeFile {
    /// Waits longer before each try, from "1s" up to "128s", and gives up after ten of them.
    Patient,
    /// Asks again every five seconds, without end.
    Stubborn,
    /// Restarts its modem every minute, without end, and does not care how long the network told it to wait.
    Broken,
}

/// What an app does when its server does not answer. Without `like`, it needs all other keys.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the keys in the schema")]
#[schemars(rename = "Reaction", deny_unknown_fields)]
pub(super) struct ReactionFile {
    /// Where the values come from that are not here.
    #[schemars(default, with = "LikeFile", transform = without_default)]
    like: Option<LikeFile>,
    /// How long the app waits for an answer, from when it wants to send. At least "1ms".
    #[schemars(default, with = "Time", transform = without_default)]
    answer_within: Option<Time>,
    /// Time from then until it tries again.
    #[schemars(default, with = "Time", transform = without_default)]
    first_wait: Option<Time>,
    /// What each further wait is multiplied by, such as 2 or 1.5.
    #[schemars(default, with = "f64", range(min = 1.0, max = MOST_GROWTH), transform = without_default)]
    grows_by: Option<f64>,
    /// The waits do not get longer than this. Not less than `first_wait`.
    #[schemars(default, with = "Time", transform = without_default)]
    longest_wait: Option<Time>,
    /// The share of each wait that is random. With "50%", it is between half of the wait and all of it.
    #[schemars(default, with = "Percent", transform = without_default)]
    random_part: Option<Percent>,
    /// How often it tries before it gives up, or `unlimited`.
    #[schemars(default, with = "TriesFile", transform = without_default)]
    tries: Option<TriesFile>,
    /// How long it sends nothing after it gave up, before it goes on as usual. Not with `tries: unlimited`.
    #[schemars(default, with = "Time", transform = without_default)]
    rest_for: Option<Time>,
    /// What it does each time.
    #[schemars(default, with = "EachTryFile", transform = without_default)]
    each_try: Option<EachTryFile>,
    /// Whether it asks again although the network told the phone to wait.
    #[schemars(default, with = "bool", transform = without_default)]
    ignores_waits: Option<bool>,
}

/// How often an app tries.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the values in the schema")]
#[schemars(untagged, rename = "Tries")]
enum TriesFile {
    /// So often.
    Most(#[schemars(range(min = 1))] u32),
    /// Without end.
    Unlimited(#[schemars(with = "String", extend("const" = "unlimited"))] ()),
}

/// How an app tries again.
#[derive(Clone, Copy, JsonSchema)]
#[expect(dead_code, reason = "only describes the words in the schema")]
#[schemars(rename = "EachTry", rename_all = "snake_case")]
enum EachTryFile {
    /// It sends the burst again that had no answer.
    SendAgain,
    /// It closes its data session and opens it again first.
    ReopenSession,
    /// The phone restarts its modem first, without a word to the network.
    RestartModem,
}

/// Reads an [`OnFailureFile`].
pub(super) fn reaction(from: &Node) -> Result<Reaction, WrongAt> {
    match &from.value {
        Yaml::Plain(_) => like(from),
        Yaml::Map(_) => changed(from),
        Yaml::List(_) => from.wrong(
            "`on_failure` is patient, stubborn or broken, or a map such as {like: patient, tries: 3}",
        ),
    }
}

fn like(from: &Node) -> Result<Reaction, WrongAt> {
    Ok(match &*word(from)? {
        "patient" => Reaction::PATIENT,
        "stubborn" => Reaction::STUBBORN,
        "broken" => Reaction::BROKEN,
        other => {
            return from.wrong(format!(
                "{other:?} is no reaction, expected patient, stubborn or broken"
            ));
        }
    })
}

fn changed(from: &Node) -> Result<Reaction, WrongAt> {
    const KEYS: [&str; 10] = [
        "like",
        "answer_within",
        "first_wait",
        "grows_by",
        "longest_wait",
        "random_part",
        "tries",
        "rest_for",
        "each_try",
        "ignores_waits",
    ];
    let written = from.keys(KEYS)?;
    let [
        like_it,
        answer_within,
        first_wait,
        grows_by,
        longest_wait,
        random_part,
        tries,
        rest_for,
        each_try,
        ignores_waits,
    ] = written;
    let usual = like_it.map(like).transpose()?;
    let tries = tries.map(tries_of).transpose()?;
    let is_endless = tries.or(usual.map(|usual| usual.tries)) == Some(None);
    if let Some(rest_for) = rest_for.filter(|_| is_endless) {
        return rest_for.wrong("an app that never gives up does not rest, so leave out `rest_for`");
    }
    let needs_rest = !is_endless && usual.is_none_or(|usual| usual.tries.is_none());
    let missing = KEYS.iter().zip(&written).filter(|(key, value)| {
        let is_needed = match **key {
            "like" => false,
            "rest_for" => needs_rest,
            _ => usual.is_none(),
        };
        is_needed && value.is_none()
    });
    let missing: Vec<_> = missing.map(|(key, _)| format!("`{key}`")).collect();
    if !missing.is_empty() {
        let missing = missing.join(", ");
        return from.wrong(if usual.is_none() {
            format!("without `like`, `on_failure` needs all its keys, but {missing} is not there")
        } else {
            format!("an app that gives up needs {missing}")
        });
    }
    // What is missing was reported.
    let usual = usual.unwrap_or(Reaction::PATIENT);
    let time = |from: Option<&Node>, usual| from.map_or(Ok(usual), time);
    let first = time(first_wait, usual.first_wait)?;
    let longest = time(longest_wait, usual.longest_wait.max(first))?;
    if let Some(at) = longest_wait.filter(|_| longest < first) {
        return at.wrong("`longest_wait` cannot be less than `first_wait`");
    }
    let within = time(answer_within, usual.answer_within)?;
    if let Some(at) = answer_within.filter(|_| within < LEAST_ANSWER_TIME) {
        return at.wrong("an app waits at least `1ms` for an answer");
    }
    let percent = random_part.map(|from| {
        let percent = Percent::try_from(text(from));
        percent.or_else(|message| from.wrong(message))
    });
    Ok(Reaction {
        answer_within: within,
        first_wait: first,
        grows_by_percent: grows_by.map_or(Ok(usual.grows_by_percent), growth)?,
        longest_wait: longest,
        random_percent: percent.transpose()?.map_or(usual.random_percent, |it| it.0),
        tries: tries.unwrap_or(usual.tries),
        rest_for: if is_endless {
            Duration::ZERO
        } else {
            time(rest_for, usual.rest_for)?
        },
        each_try: each_try.map_or(Ok(usual.each_try), way_to_try)?,
        ignores_waits: ignores_waits.map_or(Ok(usual.ignores_waits), yes_or_no)?,
    })
}

fn time(from: &Node) -> Result<Duration, WrongAt> {
    let time = Time::try_from(text(from));
    time.map(|time| time.0)
        .or_else(|message| from.wrong(message))
}

/// Nothing if it tries without end.
fn tries_of(from: &Node) -> Result<Option<u32>, WrongAt> {
    let tries = match &from.value {
        Yaml::Plain(Json::String(word)) if word == "unlimited" => return Ok(None),
        Yaml::Plain(Json::Number(number)) => number.as_u64().and_then(|it| u32::try_from(it).ok()),
        _ => None,
    };
    match tries.filter(|tries| *tries > 0) {
        Some(tries) => Ok(Some(tries)),
        None => from.wrong("`tries` is a whole number from 1 on, or `unlimited`"),
    }
}

fn growth(from: &Node) -> Result<u32, WrongAt> {
    let number = match &from.value {
        Yaml::Plain(Json::Number(number)) => number.as_f64(),
        _ => None,
    };
    let percent = number
        .filter(|number| (1.0..=MOST_GROWTH).contains(number))
        .map(|number| number * 100.0);
    match percent.filter(|percent| (percent - percent.round()).abs() < 1e-6) {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "it is between 100 and 10,000"
        )]
        Some(percent) => Ok(percent.round() as u32),
        None => from.wrong(format!(
            "`grows_by` is a number from 1 to {MOST_GROWTH} with up to two decimals"
        )),
    }
}

fn way_to_try(from: &Node) -> Result<EachTry, WrongAt> {
    Ok(match &*word(from)? {
        "send_again" => EachTry::SendAgain,
        "reopen_session" => EachTry::ReopenSession,
        "restart_modem" => EachTry::RestartModem,
        other => {
            return from.wrong(format!(
                "{other:?} is no way to try again, expected send_again, reopen_session or restart_modem"
            ));
        }
    })
}

fn yes_or_no(from: &Node) -> Result<bool, WrongAt> {
    match from.value {
        Yaml::Plain(Json::Bool(is_so)) => Ok(is_so),
        _ => from.wrong("`ignores_waits` is `true` or `false`"),
    }
}

fn word(from: &Node) -> Result<String, WrongAt> {
    if matches!(from.value, Yaml::Map(_) | Yaml::List(_)) {
        // As the YAML library says it about other words.
        return from.wrong("expected string scalar");
    }
    Ok(text(from))
}
