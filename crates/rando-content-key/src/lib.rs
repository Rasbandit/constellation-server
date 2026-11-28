//! The content address of a file: its SHA-256. One definition for the seed format's package
//! keys and the server's blob store, which checks every read against it.
#![no_std]

use sha2::{Digest, Sha256};

/// A content address: the SHA-256 of a file ([`key_of`]).
pub type Key = [u8; 32];

/// The content address of `bytes`.
#[must_use]
pub fn key_of(bytes: &[u8]) -> Key {
    Sha256::digest(bytes).into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_key_is_the_sha256_of_the_bytes() {
        // SHA-256 of the empty input (FIPS 180-4 test vector).
        let empty = super::key_of(b"");
        assert_eq!(empty[..4], [0xe3, 0xb0, 0xc4, 0x42]);
        assert_eq!(empty[28..], [0x78, 0x52, 0xb8, 0x55]);
    }
}
