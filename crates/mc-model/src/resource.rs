//! Runtime access to vanilla resources (blockstates, models, textures).
//!
//! Nothing is read from the repository: everything comes from the user's own
//! client jar at runtime, or from an in-memory fixture source in tests. The
//! [`ResourceSource`] trait is the only access path, so the parser and baker
//! are testable without a jar.

use std::collections::BTreeMap;
use std::path::Path;

/// The subset of vanilla resources the model pipeline needs.
pub trait ResourceSource: Send + Sync {
    /// Raw JSON of `assets/minecraft/blockstates/<name>.json`.
    fn blockstate(&self, name: &str) -> Option<Vec<u8>>;
    /// Raw JSON of `assets/minecraft/models/<path>.json`.
    fn model(&self, path: &str) -> Option<Vec<u8>>;
    /// Raw PNG bytes of `assets/minecraft/textures/<path>.png`.
    fn texture(&self, path: &str) -> Option<Vec<u8>>;
    /// Every texture file key (path without `.png`), e.g. `block/stone`.
    fn texture_names(&self) -> Vec<String>;
}

/// An in-memory source, used by tests.
#[derive(Default, Clone)]
pub struct MemorySource {
    blockstates: BTreeMap<String, Vec<u8>>,
    models: BTreeMap<String, Vec<u8>>,
    textures: BTreeMap<String, Vec<u8>>,
}

impl MemorySource {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_blockstate(mut self, name: &str, json: Vec<u8>) -> Self {
        self.blockstates.insert(name.to_string(), json);
        self
    }
    pub fn with_model(mut self, path: &str, json: Vec<u8>) -> Self {
        self.models.insert(path.to_string(), json);
        self
    }
    pub fn with_texture(mut self, path: &str, png: Vec<u8>) -> Self {
        self.textures.insert(path.to_string(), png);
        self
    }
}

impl ResourceSource for MemorySource {
    fn blockstate(&self, name: &str) -> Option<Vec<u8>> {
        self.blockstates.get(name).cloned()
    }
    fn model(&self, path: &str) -> Option<Vec<u8>> {
        self.models.get(path).cloned()
    }
    fn texture(&self, path: &str) -> Option<Vec<u8>> {
        self.textures.get(path).cloned()
    }
    fn texture_names(&self) -> Vec<String> {
        self.textures.keys().cloned().collect()
    }
}

/// A source backed by the user's client jar.
pub struct JarSource {
    blockstates: BTreeMap<String, Vec<u8>>,
    models: BTreeMap<String, Vec<u8>>,
    textures: BTreeMap<String, Vec<u8>>,
}

impl JarSource {
    /// Reads every blockstate, model and texture from the jar at `jar`.
    pub fn open(jar: &Path) -> Result<JarSource, String> {
        let bytes = std::fs::read(jar)
            .map_err(|e| format!("cannot read client jar {}: {e}", jar.display()))?;
        let mut blockstates = BTreeMap::new();
        for (name, data) in
            mc_protocol::zip::read_entries_with_prefix(&bytes, "assets/minecraft/blockstates/")
                .map_err(|e| format!("cannot read blockstates from {}: {e}", jar.display()))?
        {
            if let Some(file) = name.rsplit('/').next() {
                if let Some(key) = file.strip_suffix(".json") {
                    blockstates.insert(key.to_string(), data);
                }
            }
        }
        let mut models = BTreeMap::new();
        for (name, data) in
            mc_protocol::zip::read_entries_with_prefix(&bytes, "assets/minecraft/models/")
                .map_err(|e| format!("cannot read models from {}: {e}", jar.display()))?
        {
            if let Some(file) = name.rsplit('/').next() {
                if let Some(key) = file.strip_suffix(".json") {
                    // Store by the path under models/, e.g. "block/stone".
                    let path = name
                        .strip_prefix("assets/minecraft/models/")
                        .and_then(|p| p.strip_suffix(".json"))
                        .unwrap_or(key);
                    models.insert(path.to_string(), data);
                }
            }
        }
        let mut textures = BTreeMap::new();
        for (name, data) in
            mc_protocol::zip::read_entries_with_prefix(&bytes, "assets/minecraft/textures/")
                .map_err(|e| format!("cannot read textures from {}: {e}", jar.display()))?
        {
            if let Some(file) = name.rsplit('/').next() {
                if let Some(key) = file.strip_suffix(".png") {
                    let path = name
                        .strip_prefix("assets/minecraft/textures/")
                        .and_then(|p| p.strip_suffix(".png"))
                        .unwrap_or(key);
                    textures.insert(path.to_string(), data);
                }
            }
        }
        Ok(JarSource {
            blockstates,
            models,
            textures,
        })
    }
}

impl ResourceSource for JarSource {
    fn blockstate(&self, name: &str) -> Option<Vec<u8>> {
        self.blockstates.get(name).cloned()
    }
    fn model(&self, path: &str) -> Option<Vec<u8>> {
        self.models.get(path).cloned()
    }
    fn texture(&self, path: &str) -> Option<Vec<u8>> {
        self.textures.get(path).cloned()
    }
    fn texture_names(&self) -> Vec<String> {
        self.textures.keys().cloned().collect()
    }
}

/// Strips the `minecraft:` namespace and any leading slash.
pub fn bare(name: &str) -> &str {
    name.strip_prefix("minecraft:")
        .unwrap_or(name)
        .trim_start_matches('/')
}
