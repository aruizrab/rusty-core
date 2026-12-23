use rand_chacha::ChaCha8Rng;
use rand_core::SeedableRng;
use rusty_core_node::NodeId;
use serde::{Deserialize, Serialize};

/// The random numbers of one node.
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
    pub fn new(seed: u64, node: NodeId) -> Self {
        Position {
            seed,
            stream: node.as_u64(),
            word: 0,
        }
        .into()
    }

    pub fn rng(&mut self) -> &mut ChaCha8Rng {
        &mut self.rng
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
    extern crate std;

    use std::vec::Vec;

    use rand_core::Rng;

    use super::*;

    #[test]
    fn a_saved_stream_continues_from_any_position() {
        // The generator works in blocks of 64 words, so go past two of them.
        for words in 0..140 {
            let mut original = RandomStream::new(7, NodeId::new(2, 3));
            for _ in 0..words {
                original.rng().next_u32();
            }
            let saved = serde_json::to_string(&original).unwrap();
            let mut restored: RandomStream = serde_json::from_str(&saved).unwrap();

            let draw = |stream: &mut RandomStream| {
                let mut bytes = [0; 5];
                stream.rng().fill_bytes(&mut bytes);
                let numbers: Vec<_> = (0..80).map(|_| stream.rng().next_u64()).collect();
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
