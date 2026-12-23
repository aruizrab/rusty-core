//! What the fuzz targets share.

use peak_alloc::PeakAlloc;

#[global_allocator]
static MEMORY: PeakAlloc = PeakAlloc;

/// Decodes octets, and panics if that takes much more memory than they do.
pub fn bounded<T>(octets: &[u8], decode: impl FnOnce(&[u8]) -> T) -> T {
    MEMORY.reset_peak_usage();
    let before = MEMORY.current_usage();
    let result = decode(octets);
    let peak = MEMORY.peak_usage().saturating_sub(before);
    let limit = 4096 + 64 * octets.len();
    assert!(
        peak <= limit,
        "{peak} octets of memory for {} octets",
        octets.len()
    );
    result
}
