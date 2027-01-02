//! Unpacks the programs of the core in a browser whose `DecompressionStream` does not know Brotli.
//! GitHub Pages and many other servers only compress with gzip, so the build packs the programs
//! itself. It is a small program of its own, because the page needs it before it has the core.

use alloc_no_stdlib::{Allocator, SliceWrapper, SliceWrapperMut};
use brotli_decompressor::{BrotliDecompressStream, BrotliResult, BrotliState};
use wasm_bindgen::prelude::*;

/// How much is unpacked at a time.
const BUFFER: usize = 64 * 1024;

/// The memory of the decoder, from the heap.
#[derive(Default)]
struct Cells<T>(Vec<T>);

impl<T> SliceWrapper<T> for Cells<T> {
    fn slice(&self) -> &[T] {
        &self.0
    }
}

impl<T> SliceWrapperMut<T> for Cells<T> {
    fn slice_mut(&mut self) -> &mut [T] {
        &mut self.0
    }
}

struct Heap;

impl<T: Clone + Default> Allocator<T> for Heap {
    type AllocatedMemory = Cells<T>;

    fn alloc_cell(&mut self, len: usize) -> Cells<T> {
        Cells(vec![T::default(); len])
    }

    fn free_cell(&mut self, _cells: Cells<T>) {}
}

/// Unpacks one Brotli stream, which comes in parts.
#[wasm_bindgen]
pub struct Unpacker {
    state: BrotliState<Heap, Heap, Heap>,
    has_ended: bool,
}

#[wasm_bindgen]
impl Unpacker {
    /// An unpacker at the start of a stream.
    #[wasm_bindgen(constructor)]
    #[must_use]
    #[expect(clippy::new_without_default, reason = "only JavaScript makes one")]
    pub fn new() -> Self {
        let state = BrotliState::new(Heap, Heap, Heap);
        Self {
            state,
            has_ended: false,
        }
    }

    /// Takes the next part and returns what it unpacks to.
    ///
    /// # Errors
    ///
    /// If the stream is damaged, or goes on after its end.
    pub fn push(&mut self, packed: &[u8]) -> Result<Vec<u8>, JsError> {
        self.unpack(packed).map_err(JsError::new)
    }

    /// Checks that the stream is complete.
    ///
    /// # Errors
    ///
    /// If its end is missing.
    pub fn finish(self) -> Result<(), JsError> {
        if self.has_ended {
            Ok(())
        } else {
            Err(JsError::new("the packed file is cut off"))
        }
    }
}

impl Unpacker {
    fn unpack(&mut self, packed: &[u8]) -> Result<Vec<u8>, &'static str> {
        const AFTER_END: &str = "the packed file goes on after its end";
        if self.has_ended {
            return if packed.is_empty() {
                Ok(Vec::new())
            } else {
                Err(AFTER_END)
            };
        }
        let mut unpacked = Vec::new();
        let mut buffer = vec![0; BUFFER];
        let (mut left, mut read, mut total) = (packed.len(), 0, 0);
        loop {
            let (mut room, mut written) = (buffer.len(), 0);
            let result = BrotliDecompressStream(
                &mut left,
                &mut read,
                packed,
                &mut room,
                &mut written,
                &mut buffer,
                &mut total,
                &mut self.state,
            );
            unpacked.extend_from_slice(&buffer[..written]);
            match result {
                BrotliResult::NeedsMoreOutput => {}
                BrotliResult::NeedsMoreInput => return Ok(unpacked),
                BrotliResult::ResultSuccess => {
                    self.has_ended = true;
                    return if left == 0 {
                        Ok(unpacked)
                    } else {
                        Err(AFTER_END)
                    };
                }
                BrotliResult::ResultFailure => return Err("the packed file is damaged"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "5G core " 20,000 times, packed by the Brotli of Node.js, as the build packs the programs.
    const PACKED: [u8; 30] = [
        91, 255, 112, 130, 223, 72, 140, 99, 33, 79, 190, 52, 89, 130, 212, 200, 245, 209, 88, 217,
        155, 248, 45, 28, 32, 139, 38, 16, 252, 0,
    ];

    #[test]
    fn unpacks_a_stream_that_comes_in_parts() {
        for size in [1, 7, PACKED.len()] {
            let mut stream = Unpacker::new();
            let unpacked: Vec<u8> = PACKED
                .chunks(size)
                .flat_map(|part| stream.unpack(part).expect("sound"))
                .collect();
            assert_eq!(
                unpacked,
                "5G core ".repeat(20_000).into_bytes(),
                "parts of {size}"
            );
            assert!(stream.has_ended);
        }
    }

    #[test]
    fn notices_a_stream_that_is_cut_off_or_goes_on() {
        let mut cut = Unpacker::new();
        cut.unpack(&PACKED[..PACKED.len() - 1])
            .expect("sound so far");
        assert!(!cut.has_ended);

        let mut longer = Unpacker::new();
        assert!(longer.unpack(&[&PACKED[..], &[0]].concat()).is_err());

        let mut later = Unpacker::new();
        later.unpack(&PACKED).expect("sound");
        assert!(later.unpack(&[0]).is_err());
    }

    #[test]
    fn notices_damage() {
        assert!(Unpacker::new().unpack(b"not what it should be").is_err());
    }
}
