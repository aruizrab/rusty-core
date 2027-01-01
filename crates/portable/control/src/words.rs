//! Lists of what somebody wants, which are compared with many nodes or events.

use rusty_core_types::collections::BTreeSet;

use crate::Error;

/// The most words in a list, also in `control.proto`.
const MAX_WORDS: usize = 1000;
/// The most octets of a word, also in `control.proto`. No name is as long.
const MAX_OCTETS: usize = 256;

/// The words that somebody wants, or all of them if there are none.
#[derive(Clone, Debug)]
pub(crate) struct Words(BTreeSet<String>);

impl Words {
    /// Refuses long lists, because comparing with them would keep everybody else waiting. `what`
    /// is what each word is.
    pub(crate) fn new(what: &str, words: Vec<String>) -> Result<Self, Error> {
        if words.len() > MAX_WORDS {
            let message =
                format!("a list in the filter has more than {MAX_WORDS} entries, each a {what}");
            return Err(Error::invalid(message));
        }
        if words.iter().any(|word| word.len() > MAX_OCTETS) {
            let message = format!("no {what} has more than {MAX_OCTETS} octets");
            return Err(Error::invalid(message));
        }
        Ok(Self(words.into_iter().collect()))
    }

    /// The same, for words that have to be some of `known`. Another one is a mistake that would
    /// otherwise look like silence.
    pub(crate) fn of(what: &str, words: Vec<String>, known: &[&str]) -> Result<Self, Error> {
        let words = Self::new(what, words)?;
        let unknown = words.0.iter().find(|word| !known.contains(&word.as_str()));
        match unknown {
            Some(word) => {
                let known = known.join(", ");
                let message = format!("there is no {what} {word:?}, only {known}");
                Err(Error::invalid(message))
            }
            None => Ok(words),
        }
    }

    pub(crate) fn have(&self, word: Option<&str>) -> bool {
        self.0.is_empty() || word.is_some_and(|word| self.0.contains(word))
    }
}
