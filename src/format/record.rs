//! The record format: the bytes of one row.
//!
//! A record has a header and a body. The header starts with a varint that
//! gives the header size, then one varint for each column: the serial type.
//! The body holds the values in the same order.

use super::header::TextEncoding;
use super::varint::{read_varint, varint_len, write_varint};
use crate::error::{Error, Result};
use crate::value::Value;

fn corrupt(message: &str) -> Error {
    Error::Corrupt(format!("record: {message}"))
}

/// The number of body bytes of a serial type.
fn body_len(serial_type: i64) -> Result<usize> {
    match serial_type {
        0 | 8 | 9 => Ok(0),
        1 => Ok(1),
        2 => Ok(2),
        3 => Ok(3),
        4 => Ok(4),
        5 => Ok(6),
        6 | 7 => Ok(8),
        n if n >= 12 => Ok(((n - 12) / 2) as usize),
        n => Err(corrupt(&format!("reserved serial type {n}"))),
    }
}

/// A big-endian two's-complement integer of 1 to 8 bytes.
fn signed(bytes: &[u8]) -> i64 {
    let mut value = if bytes[0] & 0x80 != 0 { -1i64 } else { 0 };
    for byte in bytes {
        value = (value << 8) | i64::from(*byte);
    }
    value
}

fn text(bytes: &[u8], encoding: TextEncoding) -> Result<String> {
    let units = |from: fn([u8; 2]) -> u16| -> Result<String> {
        if !bytes.len().is_multiple_of(2) {
            return Err(corrupt("UTF-16 text with an odd number of bytes"));
        }
        let units: Vec<u16> = bytes.chunks(2).map(|c| from([c[0], c[1]])).collect();
        String::from_utf16(&units).map_err(|_| corrupt("text is not valid UTF-16"))
    };
    match encoding {
        TextEncoding::Utf8 => std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| corrupt("text is not valid UTF-8")),
        TextEncoding::Utf16Le => units(u16::from_le_bytes),
        TextEncoding::Utf16Be => units(u16::from_be_bytes),
    }
}

fn value(serial_type: i64, bytes: &[u8], encoding: TextEncoding) -> Result<Value> {
    Ok(match serial_type {
        0 => Value::Null,
        1..=6 => Value::Integer(signed(bytes)),
        7 => {
            let real = f64::from_bits(signed(bytes) as u64);
            // SQLite reads a stored NaN as NULL.
            if real.is_nan() {
                Value::Null
            } else {
                Value::Real(real)
            }
        }
        8 => Value::Integer(0),
        9 => Value::Integer(1),
        n if n % 2 == 0 => Value::Blob(bytes.to_vec()),
        _ => Value::Text(text(bytes, encoding)?),
    })
}

/// Decode the bytes of one record into its values.
pub fn decode_record(payload: &[u8], encoding: TextEncoding) -> Result<Vec<Value>> {
    let (header_size, mut at) = read_varint(payload)?;
    let header_size = usize::try_from(header_size)
        .ok()
        .filter(|size| *size <= payload.len() && *size >= at)
        .ok_or_else(|| corrupt("the header size is larger than the payload"))?;
    let mut values = Vec::new();
    let mut body = header_size;
    while at < header_size {
        let (serial_type, used) = read_varint(&payload[at..header_size])?;
        at += used;
        let len = body_len(serial_type)?;
        let bytes = body
            .checked_add(len)
            .and_then(|end| payload.get(body..end))
            .ok_or_else(|| corrupt("the body is shorter than the serial types need"))?;
        values.push(value(serial_type, bytes, encoding)?);
        body += len;
    }
    Ok(values)
}

/// The serial type and the number of body bytes of an integer: the smallest
/// form that holds it.
fn integer_type(value: i64) -> (i64, usize) {
    match value {
        0 => (8, 0),
        1 => (9, 0),
        -0x80..=0x7f => (1, 1),
        -0x8000..=0x7fff => (2, 2),
        -0x80_0000..=0x7f_ffff => (3, 3),
        -0x8000_0000..=0x7fff_ffff => (4, 4),
        -0x8000_0000_0000..=0x7fff_ffff_ffff => (5, 6),
        _ => (6, 8),
    }
}

/// Encode values as one record. TEXT is written as UTF-8.
pub fn encode_record(values: &[Value]) -> Vec<u8> {
    let mut types = Vec::new();
    let mut body = Vec::new();
    for value in values {
        match value {
            Value::Null => write_varint(0, &mut types),
            Value::Integer(i) => {
                let (serial_type, len) = integer_type(*i);
                write_varint(serial_type, &mut types);
                body.extend_from_slice(&i.to_be_bytes()[8 - len..]);
            }
            Value::Real(r) => {
                write_varint(7, &mut types);
                body.extend_from_slice(&r.to_bits().to_be_bytes());
            }
            Value::Text(t) => {
                write_varint(13 + 2 * t.len() as i64, &mut types);
                body.extend_from_slice(t.as_bytes());
            }
            Value::Blob(b) => {
                write_varint(12 + 2 * b.len() as i64, &mut types);
                body.extend_from_slice(b);
            }
        }
    }
    // The header size counts its own varint.
    let mut header_size = types.len() + 1;
    while header_size != types.len() + varint_len(header_size as i64) {
        header_size = types.len() + varint_len(header_size as i64);
    }
    let mut record = Vec::with_capacity(header_size + body.len());
    write_varint(header_size as i64, &mut record);
    record.extend(types);
    record.extend(body);
    record
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_values_decode_to_the_same_values() {
        let mut values = vec![
            Value::Null,
            Value::Real(-0.25),
            Value::Text("héllo".into()),
            Value::Text(String::new()),
            Value::Blob(vec![0, 255]),
            Value::Blob(Vec::new()),
        ];
        for shift in [0, 7, 8, 15, 16, 23, 24, 31, 32, 47, 48, 62] {
            for i in [
                (1i64 << shift) - 1,
                1 << shift,
                -(1 << shift),
                -(1 << shift) - 1,
            ] {
                values.push(Value::Integer(i));
            }
        }
        values.extend([Value::Integer(i64::MAX), Value::Integer(i64::MIN)]);
        let record = encode_record(&values);
        assert_eq!(decode_record(&record, TextEncoding::Utf8).unwrap(), values);
    }

    #[test]
    fn integers_use_the_smallest_form() {
        let size = |i: i64| encode_record(&[Value::Integer(i)]).len() - 2;
        let sizes = [
            0,
            1,
            127,
            -128,
            128,
            32767,
            32768,
            1 << 23,
            1 << 31,
            1 << 47,
        ];
        assert_eq!(sizes.map(size), [0, 0, 1, 1, 2, 2, 3, 4, 6, 8]);
        assert_eq!(encode_record(&[Value::Integer(1)]), [2, 9]);
        assert_eq!(encode_record(&[]), [1]);
    }

    #[test]
    fn a_header_of_more_than_127_bytes_has_the_right_size() {
        for count in [126, 127, 128, 200, 16381, 16382, 16383] {
            let values = vec![Value::Null; count];
            let record = encode_record(&values);
            assert_eq!(decode_record(&record, TextEncoding::Utf8).unwrap(), values);
        }
    }

    /// Build a record from (serial type, body bytes) pairs.
    fn record(columns: &[(i64, &[u8])]) -> Vec<u8> {
        let mut types = Vec::new();
        for (serial_type, _) in columns {
            write_varint(*serial_type, &mut types);
        }
        // The size varint counts itself. One byte is enough for these tests.
        let mut out = vec![(types.len() + 1) as u8];
        out.extend(types);
        for (_, body) in columns {
            out.extend_from_slice(body);
        }
        out
    }

    fn decode(columns: &[(i64, &[u8])]) -> Result<Vec<Value>> {
        decode_record(&record(columns), TextEncoding::Utf8)
    }

    #[test]
    fn each_serial_type_from_0_to_9_decodes() {
        let values = decode(&[
            (0, &[]),
            (1, &[0x7f]),
            (2, &[0x01, 0x00]),
            (3, &[0x01, 0x00, 0x00]),
            (4, &[0x01, 0x00, 0x00, 0x00]),
            (5, &[0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            (6, &[0x01, 0, 0, 0, 0, 0, 0, 0]),
            (7, &1.5f64.to_be_bytes()),
            (8, &[]),
            (9, &[]),
        ])
        .unwrap();
        assert_eq!(
            values,
            vec![
                Value::Null,
                Value::Integer(127),
                Value::Integer(256),
                Value::Integer(65536),
                Value::Integer(1 << 24),
                Value::Integer(1 << 40),
                Value::Integer(1 << 56),
                Value::Real(1.5),
                Value::Integer(0),
                Value::Integer(1),
            ]
        );
    }

    #[test]
    fn integers_keep_their_sign() {
        let values = decode(&[
            (1, &[0xff]),
            (2, &[0xff, 0xfe]),
            (3, &[0xff, 0xff, 0xfd]),
            (3, &[0x80, 0x00, 0x00]),
            (4, &[0xff, 0xff, 0xff, 0xfc]),
            (5, &[0xff, 0xff, 0xff, 0xff, 0xff, 0xfb]),
            (5, &[0x80, 0, 0, 0, 0, 0]),
            (6, &i64::MIN.to_be_bytes()),
        ])
        .unwrap();
        let want = [-1, -2, -3, -8_388_608, -4, -5, -(1i64 << 47), i64::MIN];
        assert_eq!(values, want.map(Value::Integer).to_vec());
    }

    #[test]
    fn blob_and_text_decode() {
        let values = decode(&[
            (12, &[]),
            (13, &[]),
            (18, &[0, 1, 255]),
            (25, "héllo".as_bytes()),
        ])
        .unwrap();
        assert_eq!(
            values,
            vec![
                Value::Blob(Vec::new()),
                Value::Text(String::new()),
                Value::Blob(vec![0, 1, 255]),
                Value::Text("héllo".into()),
            ]
        );
    }

    #[test]
    fn text_decodes_in_each_encoding() {
        let word = "aé€😀";
        let le: Vec<u8> = word.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = word.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for (bytes, encoding) in [
            (word.as_bytes().to_vec(), TextEncoding::Utf8),
            (le, TextEncoding::Utf16Le),
            (be, TextEncoding::Utf16Be),
        ] {
            let payload = record(&[(13 + 2 * bytes.len() as i64, &bytes)]);
            assert_eq!(
                decode_record(&payload, encoding).unwrap(),
                vec![Value::Text(word.into())]
            );
        }
    }

    #[test]
    fn a_stored_nan_reads_as_null() {
        let values = decode(&[(7, &f64::NAN.to_be_bytes())]).unwrap();
        assert_eq!(values, vec![Value::Null]);
    }

    #[test]
    fn an_empty_record_has_no_values() {
        assert_eq!(decode(&[]).unwrap(), Vec::<Value>::new());
    }

    #[test]
    fn a_large_header_uses_a_two_byte_size() {
        // 200 NULL columns: the header is 2 + 200 bytes.
        let mut payload = Vec::new();
        write_varint(202, &mut payload);
        payload.extend([0u8; 200]);
        let values = decode_record(&payload, TextEncoding::Utf8).unwrap();
        assert_eq!(values, vec![Value::Null; 200]);
    }

    fn message(payload: &[u8], encoding: TextEncoding) -> String {
        decode_record(payload, encoding).unwrap_err().to_string()
    }

    #[test]
    fn a_varint_that_ends_early_is_corrupt() {
        assert!(message(&[], TextEncoding::Utf8).contains("varint ends early"));
        // The serial type varint goes past the end of the header.
        assert!(message(&[2, 0x81], TextEncoding::Utf8).contains("varint ends early"));
    }

    #[test]
    fn a_header_size_larger_than_the_payload_is_corrupt() {
        for payload in [&[5u8, 0][..], &[0u8][..], &[0x81, 0x00][..]] {
            assert!(message(payload, TextEncoding::Utf8).contains("header size is larger"));
        }
    }

    #[test]
    fn a_short_body_is_corrupt() {
        let mut payload = record(&[(4, &[1, 2, 3, 4])]);
        payload.pop();
        assert!(message(&payload, TextEncoding::Utf8).contains("body is shorter"));
        // A text length that does not fit in memory.
        let mut huge = vec![10u8];
        write_varint(i64::MAX, &mut huge);
        assert!(message(&huge, TextEncoding::Utf8).contains("body is shorter"));
    }

    #[test]
    fn a_reserved_serial_type_is_corrupt() {
        for serial_type in [10, 11, -1] {
            let text = message(&record(&[(serial_type, &[])]), TextEncoding::Utf8);
            assert!(text.contains("reserved serial type"), "{text}");
        }
    }

    #[test]
    fn invalid_text_is_corrupt() {
        let utf8 = record(&[(17, &[0xff, 0xfe])]);
        assert!(message(&utf8, TextEncoding::Utf8).contains("not valid UTF-8"));
        let odd = record(&[(19, &[0x61, 0x00, 0x62])]);
        assert!(message(&odd, TextEncoding::Utf16Le).contains("odd number"));
        // A high surrogate with no low surrogate.
        let lone = record(&[(17, &[0xd8, 0x00])]);
        assert!(message(&lone, TextEncoding::Utf16Be).contains("not valid UTF-16"));
    }
}
