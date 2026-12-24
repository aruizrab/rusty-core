//! What the fuzz targets share.

use peak_alloc::PeakAlloc;

#[global_allocator]
static MEMORY: PeakAlloc = PeakAlloc;

/// Decodes octets, and panics if that takes much more memory than they do: `factor`
/// octets for each of them.
///
/// `oxirush-nas` makes room for lists of at most 300 items before it reads them,
/// 12 KiB at worst. A list with a length of two octets would exceed the limit.
pub fn bounded<T>(factor: usize, octets: &[u8], decode: impl FnOnce(&[u8]) -> T) -> T {
    MEMORY.reset_peak_usage();
    let before = MEMORY.current_usage();
    let result = decode(octets);
    let peak = MEMORY.peak_usage().saturating_sub(before);
    let limit = 16 * 1024 + factor * octets.len();
    assert!(
        peak <= limit,
        "{peak} octets of memory for {} octets",
        octets.len()
    );
    result
}
