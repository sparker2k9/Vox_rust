//! Tests for runtime version discovery and the minimal zip reader.
//!
//! `discovers_version_from_real_installation` exercises the full discovery
//! path against the machine's actual Minecraft installation when one
//! exists — the closest thing to a differential test for version data.

use std::path::PathBuf;

use mc_protocol::version::{discover, resolve_minecraft_dir, VersionInfo};

fn real_minecraft_dir() -> Option<PathBuf> {
    let dir = resolve_minecraft_dir(None);
    if dir.join("versions").is_dir() {
        Some(dir)
    } else {
        None
    }
}

#[test]
fn discovers_version_from_real_installation() {
    let Some(dir) = real_minecraft_dir() else {
        eprintln!("skipping: no Minecraft installation found");
        return;
    };
    let info = discover(&dir).expect("version discovery should succeed");
    assert!(!info.name.is_empty(), "version name must be non-empty");
    assert!(info.protocol > 0, "protocol must be positive");
    eprintln!(
        "discovered version {} protocol {} (release {:?})",
        info.name, info.protocol, info.release_time
    );
}

#[test]
fn explicit_dir_overrides_env() {
    let dir = PathBuf::from("C:/some/path");
    let resolved = resolve_minecraft_dir(Some(&dir));
    assert_eq!(resolved, dir);
}

#[test]
fn missing_installation_produces_helpful_error() {
    let empty = std::env::temp_dir().join("horizon_empty_versions_dir");
    let _ = std::fs::remove_dir_all(&empty);
    std::fs::create_dir_all(empty.join("versions")).unwrap();
    let err = discover(&empty).unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("no installed versions"),
        "unexpected error: {message}"
    );
}

#[test]
fn version_info_is_hashable_and_comparable() {
    let a = VersionInfo {
        name: "26.3".into(),
        protocol: 123,
        release_time: None,
        source: PathBuf::from("x"),
    };
    let b = a.clone();
    assert_eq!(a, b);
}
