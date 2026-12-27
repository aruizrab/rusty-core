//! Puts the files of a dataset into one, so that a page can offer it as one download.

use rusty_core_control::Code;
use wasm_bindgen::prelude::wasm_bindgen;

use crate::Failure;

/// Tar archives consist of blocks of this many octets.
const BLOCK: usize = 512;

/// The largest size that eleven octal digits can say, which is 8 GiB.
const LARGEST: u64 = 0o777_7777_7777;

/// What comes before the content of a file in a tar archive in the format `ustar` of
/// POSIX.1-1988, with the extension of GNU tar for larger files, which all common programs read. It
/// has no times and no users, so the same files always give the same archive.
///
/// The content has to be filled up with zeros to a multiple of 512 octets, and 1,024 more end the
/// archive.
///
/// # Errors
///
/// If the format has no room for such a name.
#[wasm_bindgen(js_name = tarHeader)]
pub fn tar_header(name: &str, size: u64) -> Result<Vec<u8>, Failure> {
    if name.len() > 100 {
        let message = format!("the name {name} is too long for a tar archive");
        return Err(Failure::new(Code::Internal, message));
    }
    let mut header = vec![0; BLOCK];
    let mut put = |at: usize, octets: &[u8]| {
        header[at..at + octets.len()].copy_from_slice(octets);
    };
    put(0, name.as_bytes());
    put(100, b"0000644\0");
    put(108, b"0000000\0");
    put(116, b"0000000\0");
    put(136, b"00000000000\0");
    if size > LARGEST {
        put(124, &[0x80]);
        put(128, &size.to_be_bytes());
    } else {
        put(124, format!("{size:011o}\0").as_bytes());
    }
    // The checksum counts itself as spaces.
    put(148, b"        ");
    put(156, b"0");
    put(257, b"ustar\x0000");
    let sum: u32 = header.iter().copied().map(u32::from).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tar of the system reads whole archives in `scripts/check-browser.sh`.
    #[test]
    fn a_header_says_name_and_size() {
        let header = tar_header("run/a", LARGEST).unwrap();
        assert_eq!(header.len(), BLOCK);
        assert!(header.starts_with(b"run/a\0"));
        assert_eq!(&header[124..136], b"77777777777\0");
    }

    #[test]
    fn a_larger_size_is_binary() {
        let header = tar_header("a", LARGEST + 1).unwrap();
        assert_eq!(header[124..136], [0x80, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0]);
    }

    #[test]
    fn a_name_without_room_is_an_error() {
        assert!(tar_header(&"a".repeat(100), 0).is_ok());
        assert!(tar_header(&"a".repeat(101), 0).is_err());
    }
}
