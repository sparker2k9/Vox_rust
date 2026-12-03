//! Server settings: CLI flags layered over an optional `server.toml`.
//!
//! The TOML support is a deliberately tiny `key = value` subset (strings,
//! integers, booleans; `#` comments; sections ignored) so the project
//! needs no TOML dependency. Unknown keys are reported, not fatal.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The default Minecraft server port.
pub const DEFAULT_PORT: u16 = 25_565;

/// Parsed `server.toml` (or empty).
#[derive(Clone, Debug, Default)]
pub struct TomlFile {
    values: BTreeMap<String, String>,
}

impl TomlFile {
    /// Parses the minimal `key = value` subset; returns an error message
    /// for malformed lines instead of failing the whole file.
    pub fn parse(text: &str) -> Result<TomlFile, String> {
        let mut values = BTreeMap::new();
        for (line_no, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(format!(
                    "line {}: expected `key = value`, got {raw:?}",
                    line_no + 1
                ));
            };
            let key = key.trim();
            let value = strip_inline_comment(value.trim());
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            if key.is_empty() || value.is_empty() {
                return Err(format!("line {}: empty key or value", line_no + 1));
            }
            values.insert(key.to_string(), value.to_string());
        }
        Ok(TomlFile { values })
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn load(path: &Path) -> Result<TomlFile, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => TomlFile::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TomlFile::default()),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        }
    }
}

/// Fully resolved server settings.
#[derive(Clone, Debug)]
pub struct Settings {
    pub bind_addr: IpAddr,
    pub port: u16,
    pub motd: String,
    pub max_players: i32,
    /// Server view distance sent in the play Login packet (2â€“32).
    pub view_distance: i32,
    /// Gamemode id: 0 survival, 1 creative, 2 adventure, 3 spectator.
    pub gamemode: i32,
    /// Online mode is not implemented; when true the login phase rejects
    /// every client with a clear message (explicit TODO).
    pub online_mode: bool,
    /// Login-state compression threshold (vanilla default 256; negative
    /// disables compression entirely).
    pub compression_threshold: i32,
    /// Name of the vanilla version folder used for verification.
    pub version_id: String,
    pub minecraft_dir: Option<PathBuf>,
    pub cache_dir: PathBuf,
    /// World directory (relative to the server working directory).
    pub world_dir: PathBuf,
    /// World generator: "flat" or "void".
    pub level_type: String,
    pub keep_alive_interval: Duration,
    pub keep_alive_timeout: Duration,
    pub packet_timeout: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            bind_addr: IpAddr::from([0, 0, 0, 0]),
            port: DEFAULT_PORT,
            motd: "A Horizon server \u{2014} vanilla parity in Rust".to_string(),
            max_players: 20,
            view_distance: 5,
            gamemode: 1, // creative: matches the captured reference
            online_mode: false,
            compression_threshold: 256,
            version_id: "26.3".to_string(),
            minecraft_dir: None,
            cache_dir: PathBuf::from("cache/vanilla"),
            world_dir: PathBuf::from("world"),
            level_type: "flat".to_string(),
            keep_alive_interval: Duration::from_secs(15),
            keep_alive_timeout: Duration::from_secs(30),
            packet_timeout: Duration::from_secs(30),
        }
    }
}

/// Recognized `server.toml` keys with their target field.
const KNOWN_KEYS: &[&str] = &[
    "port",
    "bind",
    "motd",
    "max-players",
    "view-distance",
    "gamemode",
    "online-mode",
    "compression-threshold",
    "version-id",
    "minecraft-dir",
    "cache-dir",
];

impl Settings {
    /// Applies a parsed server.toml on top of the defaults.
    pub fn apply_toml(&mut self, toml: &TomlFile) -> Result<(), String> {
        for key in toml.values.keys() {
            if !KNOWN_KEYS.contains(&key.as_str()) {
                return Err(format!(
                    "unknown server.toml key {key:?}; known keys: {}",
                    KNOWN_KEYS.join(", ")
                ));
            }
        }
        if let Some(v) = toml.get("port") {
            self.port = v.parse().map_err(|_| format!("invalid port: {v}"))?;
        }
        if let Some(v) = toml.get("bind") {
            self.bind_addr = v
                .parse()
                .map_err(|_| format!("invalid bind address: {v}"))?;
        }
        if let Some(v) = toml.get("motd") {
            self.motd = v.to_string();
        }
        if let Some(v) = toml.get("max-players") {
            self.max_players = v.parse().map_err(|_| format!("invalid max-players: {v}"))?;
        }
        if let Some(v) = toml.get("view-distance") {
            let d: i32 = v
                .parse()
                .map_err(|_| format!("invalid view-distance: {v}"))?;
            if !(2..=32).contains(&d) {
                return Err(format!("view-distance must be 2..=32, got {d}"));
            }
            self.view_distance = d;
        }
        if let Some(v) = toml.get("gamemode") {
            let g: i32 = v.parse().map_err(|_| format!("invalid gamemode: {v}"))?;
            if !(0..=3).contains(&g) {
                return Err(format!("gamemode must be 0..=3, got {g}"));
            }
            self.gamemode = g;
        }
        if let Some(v) = toml.get("online-mode") {
            self.online_mode = v.parse().map_err(|_| format!("invalid online-mode: {v}"))?;
        }
        if let Some(v) = toml.get("compression-threshold") {
            self.compression_threshold = v
                .parse()
                .map_err(|_| format!("invalid compression-threshold: {v}"))?;
        }
        if let Some(v) = toml.get("version-id") {
            self.version_id = v.to_string();
        }
        if let Some(v) = toml.get("minecraft-dir") {
            self.minecraft_dir = Some(PathBuf::from(v));
        }
        if let Some(v) = toml.get("cache-dir") {
            self.cache_dir = PathBuf::from(v);
        }
        Ok(())
    }

    /// Applies CLI arguments (same spellings as the toml keys, dashed).
    pub fn apply_args(&mut self, args: &[String]) -> Result<(), String> {
        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            let value = || -> Result<String, String> {
                args.get(i + 1)
                    .cloned()
                    .ok_or_else(|| format!("{arg} requires a value"))
            };
            match arg {
                "--help" | "-h" => return Err(String::new()),
                "--port" => {
                    let v = value()?;
                    self.port = v.parse().map_err(|_| format!("invalid port: {v}"))?;
                }
                "--bind" => {
                    let v = value()?;
                    self.bind_addr = v.parse().map_err(|_| format!("invalid bind: {v}"))?;
                }
                "--motd" => self.motd = value()?,
                "--max-players" => {
                    let v = value()?;
                    self.max_players = v.parse().map_err(|_| format!("invalid max-players: {v}"))?;
                }
                "--view-distance" => {
                    let v = value()?;
                    let d: i32 = v.parse().map_err(|_| format!("invalid view-distance: {v}"))?;
                    if !(2..=32).contains(&d) {
                        return Err(format!("view-distance must be 2..=32, got {d}"));
                    }
                    self.view_distance = d;
                }
                "--gamemode" => {
                    let v = value()?;
                    let g: i32 = v.parse().map_err(|_| format!("invalid gamemode: {v}"))?;
                    if !(0..=3).contains(&g) {
                        return Err(format!("gamemode must be 0..=3, got {g}"));
                    }
                    self.gamemode = g;
                }
                "--online-mode" => {
                    let v = value()?;
                    self.online_mode = v.parse().map_err(|_| format!("invalid online-mode: {v}"))?;
                }
                "--compression-threshold" => {
                    let v = value()?;
                    self.compression_threshold = v
                        .parse()
                        .map_err(|_| format!("invalid compression-threshold: {v}"))?;
                }
                "--version-id" => self.version_id = value()?,
                "--minecraft-dir" => self.minecraft_dir = Some(PathBuf::from(value()?)),
                "--cache-dir" => self.cache_dir = PathBuf::from(value()?),
                other => {
                    return Err(format!(
                        "unknown argument {other:?} (known: --port --bind --motd --max-players --view-distance --gamemode --online-mode --compression-threshold --version-id --minecraft-dir --cache-dir --help)"
                    ))
                }
            }
            i += 2;
        }
        Ok(())
    }

    /// Abilities flags matching a gamemode (creative value captured from
    /// vanilla; the others derived from the protocol documentation).
    pub fn abilities_flags(&self) -> u8 {
        match self.gamemode {
            1 => 0x0D, // invulnerable | allow flying | instant build (captured)
            3 => 0x07, // invulnerable | flying | allow flying
            _ => 0x00,
        }
    }
}

/// Strips a trailing `#` comment, honoring double-quoted values.
fn strip_inline_comment(value: &str) -> &str {
    let mut in_quotes = false;
    for (idx, ch) in value.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => return value[..idx].trim_end(),
            _ => {}
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comments_and_quotes() {
        let toml = TomlFile::parse(
            "port = 25565   # inline comment\nmotd = \"a #b\"  # keeps the hash\n# full comment\n",
        )
        .unwrap();
        assert_eq!(toml.get("port"), Some("25565"));
        assert_eq!(toml.get("motd"), Some("a #b"));
    }

    #[test]
    fn rejects_unknown_keys_and_bad_lines() {
        // Parse accepts unknown keys; apply_toml rejects them.
        let toml = TomlFile::parse("wat = 1\n").unwrap();
        assert!(Settings::default().apply_toml(&toml).is_err());
        assert!(TomlFile::parse("port\n").is_err());
    }

    #[test]
    fn apply_toml_maps_everything() {
        let toml =
            TomlFile::parse("port = 26000\nview-distance = 8\ngamemode = 3\nonline-mode = false\n")
                .unwrap();
        let mut settings = Settings::default();
        settings.apply_toml(&toml).unwrap();
        assert_eq!(settings.port, 26000);
        assert_eq!(settings.view_distance, 8);
        assert_eq!(settings.gamemode, 3);
        assert_eq!(settings.abilities_flags(), 0x07);
    }
}
