//! The variable-length integer of the file format.
//!
//! A varint has 1 to 9 bytes. Each of the first 8 bytes gives 7 bits, and its
//! high bit says that more bytes follow. The ninth byte gives 8 bits. The
//! value is a 64-bit two's-complement integer, most significant bits first.

use crate::error::{Error, Result};

/// Decode the varint at the start of `bytes`. Returns the value and the
/// number of bytes that the varint uses.
pub fn read_varint(bytes: &[u8]) -> Result<(i64, usize)> {
    let mut value: u64 = 0;
    for (i, byte) in bytes.iter().take(8).enumerate() {
        value = (value << 7) | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Ok((value as i64, i + 1));
        }
    }
    match bytes.get(8) {
        Some(byte) => Ok((((value << 8) | u64::from(*byte)) as i64, 9)),
        None => Err(Error::Corrupt("a varint ends early".into())),
    }
}

/// Add the varint of `value` to `out`, in the shortest form.
pub fn write_varint(value: i64, out: &mut Vec<u8>) {
    let value = value as u64;
    if value >> 56 != 0 {
        for i in 0..8 {
            out.push(((value >> (57 - 7 * i)) & 0x7f) as u8 | 0x80);
        }
        out.push(value as u8);
        return;
    }
    let groups = (1..8).rfind(|n| value >> (7 * n) != 0).unwrap_or(0);
    for i in (1..=groups).rev() {
        out.push(((value >> (7 * i)) & 0x7f) as u8 | 0x80);
    }
    out.push((value & 0x7f) as u8);
}

/// The number of bytes of the varint of `value`.
pub fn varint_len(value: i64) -> usize {
    let mut out = Vec::with_capacity(9);
    write_varint(value, &mut out);
    out.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(value: i64) -> Vec<u8> {
        let mut out = Vec::new();
        write_varint(value, &mut out);
        out
    }

    #[test]
    fn known_byte_patterns_decode() {
        assert_eq!(read_varint(&[0x00]).unwrap(), (0, 1));
        assert_eq!(read_varint(&[0x7f]).unwrap(), (127, 1));
        assert_eq!(read_varint(&[0x81, 0x00]).unwrap(), (128, 2));
        assert_eq!(read_varint(&[0x82, 0x2c]).unwrap(), (300, 2));
        assert_eq!(read_varint(&[0xff, 0x7f]).unwrap(), (16383, 2));
        assert_eq!(read_varint(&[0x81, 0x80, 0x00]).unwrap(), (16384, 3));
        // Bytes after the varint are not read.
        assert_eq!(read_varint(&[0x05, 0xff, 0xff]).unwrap(), (5, 1));
    }

    #[test]
    fn each_length_from_1_to_9_round_trips() {
        for length in 1..=9usize {
            // The smallest and the largest value of each length.
            let low: u64 = if length == 1 {
                0
            } else {
                1 << (7 * (length - 1))
            };
            let high: u64 = if length == 9 {
                u64::MAX
            } else {
                (1 << (7 * length)) - 1
            };
            for value in [low, high] {
                let bytes = encoded(value as i64);
                assert_eq!(bytes.len(), length, "value {value:#x}");
                assert_eq!(varint_len(value as i64), length);
                assert_eq!(read_varint(&bytes).unwrap(), (value as i64, length));
            }
        }
    }

    #[test]
    fn the_largest_and_a_negative_value_use_nine_bytes() {
        assert_eq!(encoded(i64::MAX).len(), 9);
        assert_eq!(read_varint(&encoded(i64::MAX)).unwrap(), (i64::MAX, 9));
        assert_eq!(encoded(-1), [0xff; 9]);
        assert_eq!(read_varint(&[0xff; 9]).unwrap(), (-1, 9));
        assert_eq!(read_varint(&encoded(i64::MIN)).unwrap(), (i64::MIN, 9));
        assert_eq!(read_varint(&encoded(-12345)).unwrap(), (-12345, 9));
    }

    #[test]
    fn a_varint_that_ends_early_is_corrupt() {
        assert!(read_varint(&[]).is_err());
        assert!(read_varint(&[0x80]).is_err());
        assert!(read_varint(&[0xff; 8]).is_err());
        let err = read_varint(&[0x81, 0x82]).unwrap_err();
        assert_eq!(err, Error::Corrupt("a varint ends early".into()));
    }
}
