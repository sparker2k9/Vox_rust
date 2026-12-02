//! Runtime discovery of the installed game's version name and protocol
//! number.
//!
//! Nothing about the game is hardcoded. The version *name* comes from the
//! launcher's version JSON (`versions/<id>/<id>.json`); the protocol
//! *number* is not stored there by current launchers, so it is read from
//! the game's own embedded `version.json` inside the installed client
//! jar, which carries a `protocol_version` field. If Mojang ever adds the
//! field to the launcher JSON, it is picked up automatically first.
//!
//! Resolution order for the Minecraft directory:
//! explicit `--minecraft-dir` argument, then the `HORIZON_MINECRAFT_DIR`
//! environment variable, then the platform default
//! (`%APPDATA%\.minecraft` on Windows, `~/.minecraft` on Linux,
//! `~/Library/Application Support/minecraft` on macOS).

use std::path::{Path, PathBuf};

use serde_json::Value as Json;

use crate::error::{Error, Result};
use crate::zip;

/// The version this milestone targets. Used *only* to prefer an installed
/// version among several when auto-detecting; every value surfaced by this
/// module is read from the game's own files at runtime.
pub const TARGET_MILESTONE_VERSION: &str = "26.3";

/// Version facts discovered from the installed game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionInfo {
    /// Version name/id, e.g. `26.3` — from the version JSON.
    pub name: String,
    /// Protocol version number — from the jar's embedded `version.json`
    /// (or the launcher JSON if Mojang adds it there).
    pub protocol: i32,
    /// Release timestamp string from the launcher JSON, if available.
    pub release_time: Option<String>,
    /// Where the data came from (for logs and diagnostics).
    pub source: PathBuf,
}

/// Resolves the Minecraft directory: explicit path, env override, or the
/// platform default.
pub fn resolve_minecraft_dir(explicit: Option<&Path>) -> PathBuf {
    if let Some(dir) = explicit {
        return dir.to_path_buf();
    }
    if let Some(env_dir) = std::env::var_os("HORIZON_MINECRAFT_DIR") {
        return PathBuf::from(env_dir);
    }
    default_minecraft_dir()
}

fn default_minecraft_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join(".minecraft");
        }
        PathBuf::from(".minecraft")
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").unwrap_or_default();
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("minecraft")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let home = std::env::var_os("HOME").unwrap_or_default();
        PathBuf::from(home).join(".minecraft")
    }
}

/// Discovers version information from the Minecraft directory.
pub fn discover(minecraft_dir: &Path) -> Result<VersionInfo> {
    let versions_dir = minecraft_dir.join("versions");
    let candidates = list_versions(&versions_dir)?;
    if candidates.is_empty() {
        return Err(Error::Version(format!(
            "no installed versions found under {}",
            versions_dir.display()
        )));
    }

    let chosen = choose_version(&candidates);
    finish_discovery(&chosen.dir, &chosen.meta)
}

/// Strict discovery for the server startup path: only the exact vanilla
/// version folder is accepted (`versions/<version_id>/<version_id>.json`
/// plus the jar), with a clear error that says what is missing and where
/// it looked. Fabric/modded profiles are never read.
pub fn discover_strict(minecraft_dir: &Path, version_id: &str) -> Result<VersionInfo> {
    let dir = minecraft_dir.join("versions").join(version_id);
    let json_path = dir.join(format!("{version_id}.json"));
    let jar_path = dir.join(format!("{version_id}.jar"));
    if !json_path.is_file() || !jar_path.is_file() {
        return Err(Error::Version(format!(
            "vanilla version {version_id:?} not found: expected {} and {} (install the vanilla version in the launcher, or point --minecraft-dir at the right .minecraft)",
            json_path.display(),
            jar_path.display()
        )));
    }
    let Some(meta) = load_meta(&dir) else {
        return Err(Error::Version(format!(
            "cannot parse {}",
            json_path.display()
        )));
    };
    finish_discovery(&dir, &meta)
}

fn finish_discovery(dir: &Path, meta: &VersionMeta) -> Result<VersionInfo> {
    // Protocol number: launcher JSON field if present, else the jar's
    // embedded version.json.
    let protocol = meta
        .protocol_from_launcher_json
        .or_else(|| protocol_from_jar(dir, &meta.id));
    let Some(protocol) = protocol else {
        return Err(Error::Version(format!(
            "no protocol version found for {} (neither the launcher JSON nor the client jar carried one)",
            meta.id
        )));
    };

    Ok(VersionInfo {
        name: meta.id.clone(),
        protocol,
        release_time: meta.release_time.clone(),
        source: dir.join(format!("{}.jar", meta.id)),
    })
}

struct VersionCandidate {
    dir: PathBuf,
    meta: VersionMeta,
}

#[derive(Clone, Debug)]
struct VersionMeta {
    id: String,
    release_time: Option<String>,
    is_release: bool,
    protocol_from_launcher_json: Option<i32>,
}

/// Loads a version's launcher JSON (`<dir>/<id>.json`).
fn load_meta(dir: &Path) -> Option<VersionMeta> {
    let id = dir.file_name()?.to_str()?.to_string();
    let json_path = dir.join(format!("{id}.json"));
    let raw = std::fs::read_to_string(json_path).ok()?;
    let json: Json = serde_json::from_str(&raw).ok()?;
    // Current launcher JSONs do not carry the protocol number, but check
    // the plausible field names anyway so a future format is picked up.
    let protocol = json
        .get("protocol_version")
        .or_else(|| json.get("protocol"))
        .and_then(Json::as_i64)
        .and_then(|v| i32::try_from(v).ok());
    Some(VersionMeta {
        id,
        release_time: json
            .get("releaseTime")
            .and_then(Json::as_str)
            .map(String::from),
        is_release: json.get("type").and_then(Json::as_str) == Some("release"),
        protocol_from_launcher_json: protocol,
    })
}

fn list_versions(versions_dir: &Path) -> Result<Vec<VersionCandidate>> {
    let entries = std::fs::read_dir(versions_dir)
        .map_err(|e| Error::Version(format!("cannot read {}: {e}", versions_dir.display())))?;
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if let Some(meta) = load_meta(&path) {
            candidates.push(VersionCandidate { dir: path, meta });
        }
    }
    Ok(candidates)
}

/// Chooses among installed versions: the milestone target if present,
/// otherwise the newest release (falling back to newest of anything).
fn choose_version(candidates: &[VersionCandidate]) -> &VersionCandidate {
    if let Some(target) = candidates
        .iter()
        .find(|c| c.meta.id == TARGET_MILESTONE_VERSION)
    {
        return target;
    }
    let releases: Vec<&VersionCandidate> =
        candidates.iter().filter(|c| c.meta.is_release).collect();
    let pool: Vec<&VersionCandidate> = if releases.is_empty() {
        candidates.iter().collect()
    } else {
        releases
    };
    pool.iter()
        .copied()
        .max_by(|a, b| cmp_meta(a, b))
        .unwrap_or(&candidates[0])
}

/// Orders two versions by release time, then id, for "newest" selection.
fn cmp_meta(a: &VersionCandidate, b: &VersionCandidate) -> std::cmp::Ordering {
    a.meta
        .release_time
        .as_deref()
        .unwrap_or("")
        .cmp(b.meta.release_time.as_deref().unwrap_or(""))
        .then_with(|| a.meta.id.cmp(&b.meta.id))
}

/// Reads `protocol_version` from the jar's embedded `version.json`.
fn protocol_from_jar(version_dir: &Path, id: &str) -> Option<i32> {
    let jar_path = version_dir.join(format!("{id}.jar"));
    if !jar_path.is_file() {
        return None;
    }
    let embedded = zip::read_entry_from_file(&jar_path, "version.json").ok()?;
    let json: Json = serde_json::from_slice(&embedded).ok()?;
    json.get("protocol_version")
        .and_then(Json::as_i64)
        .and_then(|v| i32::try_from(v).ok())
}
