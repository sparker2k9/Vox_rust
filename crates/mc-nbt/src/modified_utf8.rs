//! Java "modified UTF-8" codec (the encoding of `DataInput.readUTF` /
//! `DataOutput.writeUTF`), which NBT strings use.
//!
//! Differences from standard UTF-8:
//!
//! * NUL is encoded as the two-byte sequence `C0 80` instead of `00`.
//! * Code points above U+FFFF are encoded as a surrogate pair, with each
//!   surrogate encoded in three bytes (CESU-8 style); four-byte sequences
//!   never occur.
//! * One-, two- and three-byte forms otherwise match standard UTF-8, and
//!   overlong encodings (like `C0 80`) are accepted by the decoder the
//!   same way Java's reader accepts them.

use crate::{Error, Result};

/// Decodes modified UTF-8 bytes into a Rust `String`.
///
/// Lone surrogates are rejected: Java strings can carry them, Rust
/// strings cannot, and real game data never contains them.
pub fn decode(bytes: &[u8]) -> Result<String> {
    let mut out = String::with_capacity(bytes.len());
    let mut iter = bytes.iter().copied();
    while let Some(b0) = iter.next() {
        if b0 < 0x80 {
            // Includes raw 0x00, which Java's readUTF also decodes to U+0000.
            out.push(b0 as char);
        } else if b0 & 0xE0 == 0xC0 {
            let b1 = continuation(&mut iter)?;
            let unit = (u32::from(b0 & 0x1F) << 6) | u32::from(b1 & 0x3F);
            // Two-byte form maxes out at U+07FF: never a surrogate.
            out.push(char::from_u32(unit).expect("2-byte form yields a valid scalar"));
        } else if b0 & 0xF0 == 0xE0 {
            let b1 = continuation(&mut iter)?;
            let b2 = continuation(&mut iter)?;
            let unit =
                (u32::from(b0 & 0x0F) << 12) | (u32::from(b1 & 0x3F) << 6) | u32::from(b2 & 0x3F);
            match unit {
                0xD800..=0xDBFF => {
                    // High surrogate: must be immediately followed by the
                    // three-byte encoding of the matching low surrogate.
                    let hb = iter.next().ok_or(Error::InvalidModifiedUtf8(
                        "string ends after a high surrogate",
                    ))?;
                    if hb & 0xF0 != 0xE0 {
                        return Err(Error::InvalidModifiedUtf8(
                            "high surrogate not followed by a 3-byte sequence",
                        ));
                    }
                    let lb1 = continuation(&mut iter)?;
                    let lb2 = continuation(&mut iter)?;
                    let low = (u32::from(hb & 0x0F) << 12)
                        | (u32::from(lb1 & 0x3F) << 6)
                        | u32::from(lb2 & 0x3F);
                    if !(0xDC00..=0xDFFF).contains(&low) {
                        return Err(Error::InvalidModifiedUtf8(
                            "high surrogate not followed by a low surrogate",
                        ));
                    }
                    let scalar = 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
                    out.push(char::from_u32(scalar).expect("surrogate pair yields a valid scalar"));
                }
                0xDC00..=0xDFFF => {
                    return Err(Error::InvalidModifiedUtf8("lone low surrogate"));
                }
                _ => {
                    out.push(char::from_u32(unit).expect("3-byte BMP form is a valid scalar"));
                }
            }
        } else {
            // 0xF0..=0xFF: four-byte sequences and invalid leads are not
            // part of modified UTF-8.
            return Err(Error::InvalidModifiedUtf8("invalid leading byte"));
        }
    }
    Ok(out)
}

fn continuation<I: Iterator<Item = u8>>(iter: &mut I) -> Result<u8> {
    let b = iter
        .next()
        .ok_or(Error::InvalidModifiedUtf8("truncated sequence"))?;
    if b & 0xC0 == 0x80 {
        Ok(b)
    } else {
        Err(Error::InvalidModifiedUtf8("missing continuation byte"))
    }
}

/// Encodes a Rust string as modified UTF-8.
pub fn encode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 2);
    for ch in s.chars() {
        let c = u32::from(ch);
        if c == 0 {
            out.push(0xC0);
            out.push(0x80);
        } else if c < 0x80 {
            out.push(c as u8);
        } else if c < 0x800 {
            out.push(0xC0 | (c >> 6) as u8);
            out.push(0x80 | (c & 0x3F) as u8);
        } else if c <= 0xFFFF {
            push_three_bytes(&mut out, c);
        } else {
            // Supplementary planes: UTF-16 surrogate pair, each encoded
            // in three bytes.
            let rem = c - 0x1_0000;
            push_three_bytes(&mut out, 0xD800 | (rem >> 10));
            push_three_bytes(&mut out, 0xDC00 | (rem & 0x3FF));
        }
    }
    out
}

fn push_three_bytes(out: &mut Vec<u8>, unit: u32) {
    out.push(0xE0 | (unit >> 12) as u8);
    out.push(0x80 | ((unit >> 6) & 0x3F) as u8);
    out.push(0x80 | (unit & 0x3F) as u8);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_is_identity() {
        assert_eq!(encode("Hello world"), b"Hello world".to_vec());
        assert_eq!(decode(b"Hello world").unwrap(), "Hello world");
    }

    #[test]
    fn nul_uses_c0_80() {
        assert_eq!(encode("\0"), vec![0xC0, 0x80]);
        assert_eq!(decode(&[0xC0, 0x80]).unwrap(), "\0");
        // Java's reader also accepts a raw 0x00 byte.
        assert_eq!(decode(&[0x00]).unwrap(), "\0");
        assert_eq!(encode("a\0b"), vec![b'a', 0xC0, 0x80, b'b']);
    }

    #[test]
    fn two_byte_form_matches_bmp() {
        // U+00E9 (é): C3 A9, same as standard UTF-8.
        assert_eq!(encode("é"), vec![0xC3, 0xA9]);
        // U+00A7 (§, the section sign used across Minecraft text): C2 A7.
        assert_eq!(encode("§"), vec![0xC2, 0xA7]);
    }

    #[test]
    fn supplementary_chars_use_surrogate_pairs() {
        // U+1F600 (grinning face): surrogates D83D DE00, each 3-byte
        // encoded: ED A0 BD ED B8 80. Standard UTF-8 would use F0 9F 98 80.
        assert_eq!(
            encode("\u{1F600}"),
            vec![0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80]
        );
        assert_eq!(
            decode(&[0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80]).unwrap(),
            "\u{1F600}"
        );
        // Standard UTF-8 4-byte sequences are invalid here.
        assert!(decode(&[0xF0, 0x9F, 0x98, 0x80]).is_err());
    }

    #[test]
    fn malformed_input_is_rejected() {
        // Lone high surrogate.
        assert!(decode(&[0xED, 0xA0, 0xBD, b'a']).is_err());
        // Lone low surrogate.
        assert!(decode(&[0xED, 0xB8, 0x80]).is_err());
        // Truncated sequence.
        assert!(decode(&[0xC3]).is_err());
        // Bad continuation byte.
        assert!(decode(&[0xC3, 0x00]).is_err());
        // Invalid lead byte 0xFF.
        assert!(decode(&[0xFF]).is_err());
    }

    #[test]
    fn round_trips_game_like_text() {
        let text = "§aHello \0 world ✨ \u{10FFFF} end";
        let encoded = encode(text);
        assert_eq!(decode(&encoded).unwrap(), text);
    }
}
