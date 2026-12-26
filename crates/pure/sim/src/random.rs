use rand_chacha::ChaCha8Rng;
use rand_core::{Rng, SeedableRng};
use rusty_core_node::{NodeId, random_below};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Where the nodes of a run get their random numbers from.
///
/// It is part of the type of a [`Sim`](crate::Sim), so a program that asks for another source
/// than a [`Seed`] cannot get a seed by mistake. Whether others can predict the numbers is up
/// to the source.
pub trait Randomness: Clone + Serialize + DeserializeOwned {
    /// What a node has of its own.
    type Stream: Clone + Serialize + DeserializeOwned;

    /// The stream of a new node.
    fn stream(&self, node: NodeId) -> Self::Stream;

    /// What the node draws from.
    fn draw(stream: &mut Self::Stream) -> &mut dyn Rng;
}

/// A seed, from which all random numbers of a simulation follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seed(pub u64);

impl Randomness for Seed {
    type Stream = RandomStream;

    fn stream(&self, node: NodeId) -> RandomStream {
        RandomStream::new(self.0, node)
    }

    fn draw(stream: &mut RandomStream) -> &mut dyn Rng {
        &mut stream.rng
    }
}

/// A stream of random numbers: the one of a node, or one that a [`Hook`](crate::Hook) keeps.
#[derive(Clone, Serialize, Deserialize)]
#[serde(into = "Position", from = "Position")]
pub struct RandomStream {
    seed: u64,
    rng: ChaCha8Rng,
}

/// A place in a stream, which is all that has to be saved of it.
#[derive(Serialize, Deserialize)]
struct Position {
    seed: u64,
    stream: u64,
    /// In words of 32 bits from the start.
    word: u64,
}

impl RandomStream {
    /// The stream of the node with this identifier, from its start. A hook has to choose one
    /// that no node has.
    #[must_use]
    pub fn new(seed: u64, node: NodeId) -> Self {
        Position {
            seed,
            stream: node.as_u64(),
            word: 0,
        }
        .into()
    }

    /// A random number from 0 up to but not including `bound`, all equally likely. Returns 0
    /// if `bound` is 0.
    pub fn below(&mut self, bound: u64) -> u64 {
        random_below(&mut self.rng, bound)
    }
}

impl From<RandomStream> for Position {
    fn from(RandomStream { seed, rng }: RandomStream) -> Self {
        Self {
            seed,
            stream: rng.get_stream(),
            word: u64::try_from(rng.get_word_pos()).expect("nobody draws 2^64 words"),
        }
    }
}

impl From<Position> for RandomStream {
    fn from(Position { seed, stream, word }: Position) -> Self {
        let mut key = [0; 32];
        key[..8].copy_from_slice(&seed.to_le_bytes());
        let mut rng = ChaCha8Rng::from_seed(key);
        rng.set_stream(stream);
        rng.set_word_pos(word.into());
        Self { seed, rng }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    #[test]
    fn a_saved_stream_continues_from_any_position() {
        // The generator works in blocks of 64 words, so go past two of them.
        for words in 0..140 {
            let mut original = RandomStream::new(7, NodeId::new(2, 3));
            for _ in 0..words {
                original.rng.next_u32();
            }
            let saved = serde_json::to_string(&original).unwrap();
            let mut restored: RandomStream = serde_json::from_str(&saved).unwrap();

            let draw = |stream: &mut RandomStream| {
                let mut bytes = [0; 5];
                stream.rng.fill_bytes(&mut bytes);
                let numbers: Vec<_> = (0..80).map(|_| stream.rng.next_u64()).collect();
                (bytes, numbers)
            };
            assert_eq!(
                draw(&mut restored),
                draw(&mut original),
                "after {words} words"
            );
        }
    }
}
