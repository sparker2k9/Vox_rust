//! A minimal UUID type covering what the Minecraft protocol needs:
//! canonical lowercase hyphenated formatting, parsing of both hyphenated
//! and 32-hex-digit forms, and big-endian byte conversion (the wire order
//! used by the login protocol).

use std::fmt;
use std::str::FromStr;

use crate::md5;

/// A 128-bit UUID (RFC 4122), stored as one big-endian `u128`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Uuid(u128);

/// Error returned when parsing a UUID from a string fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseUuidError;

impl fmt::Display for ParseUuidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid UUID: expected 32 hex digits, with or without dashes")
    }
}

impl std::error::Error for ParseUuidError {}

impl Uuid {
    /// The nil UUID (`00000000-0000-0000-0000-000000000000`).
    pub const NIL: Uuid = Uuid(0);

    /// Wraps a raw `u128` (big-endian field order, as in `from_u128` of
    /// standard UUID libraries).
    pub const fn from_u128(value: u128) -> Self {
        Uuid(value)
    }

    /// The raw `u128` value.
    pub const fn as_u128(self) -> u128 {
        self.0
    }

    /// Builds a UUID from its 16 big-endian wire bytes.
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Uuid(u128::from_be_bytes(bytes))
    }

    /// The 16 big-endian wire bytes.
    pub fn as_bytes(self) -> [u8; 16] {
        self.0.to_be_bytes()
    }

    /// Formats as the canonical lowercase hyphenated string
    /// (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`).
    pub fn to_hyphenated_string(self) -> String {
        let [b0, b1, b2, b3, b4, b5, b6, b7, b8, b9, b10, b11, b12, b13, b14, b15] =
            self.as_bytes();
        format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            b0, b1, b2, b3, b4, b5, b6, b7, b8, b9, b10, b11, b12, b13, b14, b15
        )
    }

    /// Formats as 32 lowercase hex digits without dashes (used in some
    /// legacy game contexts, e.g. 1.7-era payload strings).
    pub fn to_simple_string(self) -> String {
        format!("{:032x}", self.0)
    }

    /// Parses a UUID from either hyphenated or undashed hex form
    /// (case-insensitive).
    pub fn parse(s: &str) -> Result<Self, ParseUuidError> {
        let hex: String = s.chars().filter(|c| *c != '-').collect();
        if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(ParseUuidError);
        }
        u128::from_str_radix(&hex, 16)
            .map(Uuid)
            .map_err(|_| ParseUuidError)
    }

    /// Java's `UUID.nameUUIDFromBytes`: an MD5-based version-3 UUID
    /// (IETF variant), exactly as the game derives offline-mode player
    /// UUIDs.
    pub fn name_uuid_from_bytes(data: &[u8]) -> Self {
        let mut digest = md5::md5(data);
        digest[6] = (digest[6] & 0x0f) | 0x30; // version 3
        digest[8] = (digest[8] & 0x3f) | 0x80; // IETF variant
        Uuid(u128::from_be_bytes(digest))
    }

    /// The offline-mode player UUID for a name: version-3 UUID over
    /// `"OfflinePlayer:" + name` (UTF-8), matching the vanilla
    /// `GameProfile` derivation exactly.
    pub fn offline_player_uuid(name: &str) -> Self {
        Self::name_uuid_from_bytes(format!("OfflinePlayer:{name}").as_bytes())
    }
}

impl FromStr for Uuid {
    type Err = ParseUuidError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse(s)
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hyphenated_string())
    }
}

impl fmt::Debug for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hyphenated_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTCH: &str = "069a79f4-44e9-4726-a5be-fca90e38aaf5";

    #[test]
    fn parses_and_formats_hyphenated() {
        let uuid: Uuid = NOTCH.parse().unwrap();
        assert_eq!(uuid.to_hyphenated_string(), NOTCH);
        assert_eq!(uuid.to_string(), NOTCH);
        // Debug should also be the hyphenated form.
        assert_eq!(format!("{uuid:?}"), NOTCH);
    }

    #[test]
    fn parses_uppercase_and_undashed() {
        let uuid: Uuid = NOTCH.to_uppercase().parse().unwrap();
        assert_eq!(uuid.to_hyphenated_string(), NOTCH);

        let simple: Uuid = "069a79f444e94726a5befca90e38aaf5".parse().unwrap();
        assert_eq!(simple.to_hyphenated_string(), NOTCH);
        assert_eq!(
            simple.to_simple_string(),
            "069a79f444e94726a5befca90e38aaf5"
        );
    }

    #[test]
    fn rejects_malformed() {
        assert!(Uuid::parse("").is_err());
        assert!(Uuid::parse("069a79f4-44e9-4726-a5be-fca90e38aaf").is_err());
        assert!(Uuid::parse("069a79f4-44e9-4726-a5be-fca90e38aafz").is_err());
        assert!(Uuid::parse("069a79f444e94726a5befca90e38aaf55").is_err());
        assert!(Uuid::parse("zzzz79f4-44e9-4726-a5be-fca90e38aaf5").is_err());
    }

    #[test]
    fn byte_conversion_is_big_endian() {
        let uuid: Uuid = NOTCH.parse().unwrap();
        let bytes = uuid.as_bytes();
        assert_eq!(bytes[0], 0x06);
        assert_eq!(bytes[3], 0xf4);
        assert_eq!(bytes[15], 0xf5);
        assert_eq!(Uuid::from_bytes(bytes), uuid);
        // u128 round trip: 0x069a79f4... as an integer.
        assert_eq!(uuid.as_u128() >> 120, 0x06);
        assert_eq!(
            Uuid::from_u128(0).to_hyphenated_string(),
            Uuid::NIL.to_hyphenated_string()
        );
        assert_eq!(
            Uuid::NIL.to_hyphenated_string(),
            "00000000-0000-0000-0000-000000000000"
        );
    }

    #[test]
    fn offline_uuids_match_java_derivation() {
        // Java: UUID.nameUUIDFromBytes("OfflinePlayer:Notch".getBytes(UTF_8))
        // — the offline UUID the vanilla server assigns for offline joins.
        // Cross-checked independently via an MD5 computation with the
        // documented version-3 / IETF-variant bit fixups.
        let notch = Uuid::offline_player_uuid("Notch");
        assert_eq!(
            notch.to_hyphenated_string(),
            "b50ad385-829d-3141-a216-7e7d7539ba7f"
        );
        // Version/variant bits are always set for v3 UUIDs.
        let any = Uuid::offline_player_uuid("zzz-unlikely-name");
        let bytes = any.as_bytes();
        assert_eq!(bytes[6] >> 4, 3);
        assert_eq!(bytes[8] >> 6, 0b10);
    }
}
