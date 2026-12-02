//! Minimal RFC 4648 base64, for the byte-valued doorway verbs.
//!
//! The doorway speaks JSON, so binary payloads (STL, BREP, STEP, IGES, …) travel
//! as base64 text. Keeping one implementation here means `part` and `mesh` encode
//! and decode the same way.

/// Encode `bytes` as standard base64 with `=` padding.
pub fn encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        out.push(ALPHABET[(chunk[0] >> 2) as usize] as char);
        out.push(ALPHABET[(((chunk[0] & 0x03) << 4) | (second >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(((second & 0x0f) << 2) | (third >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(third & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Decode standard base64 (padding optional), ignoring ASCII whitespace.
pub fn decode(text: &str) -> Result<Vec<u8>, String> {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = text
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let first = value(chunk[0]).ok_or_else(|| "invalid base64".to_string())?;
        let second = value(chunk[1]).ok_or_else(|| "invalid base64".to_string())?;
        out.push((first << 2) | (second >> 4));
        if chunk.len() > 2 && chunk[2] != b'=' {
            let third = value(chunk[2]).ok_or_else(|| "invalid base64".to_string())?;
            out.push(((second & 0x0f) << 4) | (third >> 2));
            if chunk.len() > 3 && chunk[3] != b'=' {
                let fourth = value(chunk[3]).ok_or_else(|| "invalid base64".to_string())?;
                out.push(((third & 0x03) << 6) | fourth);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_every_length() {
        for length in 0..=8 {
            let bytes: Vec<u8> = (0..length).map(|value| (value * 37 + 11) as u8).collect();
            assert_eq!(decode(&encode(&bytes)).unwrap(), bytes);
        }
    }

    #[test]
    fn matches_a_known_vector() {
        assert_eq!(encode(b"Man"), "TWFu");
        assert_eq!(encode(b"Ma"), "TWE=");
        assert_eq!(encode(b"M"), "TQ==");
        assert_eq!(decode("TWFu").unwrap(), b"Man");
    }

    #[test]
    fn rejects_a_non_alphabet_byte() {
        assert!(decode("TW$u").is_err());
    }
}
